//! `pollis-bot`: the Pollis bot runtime (#1182). See `pollis-bot/README.md`.

use std::process::ExitCode;

use pollis_bot::cli::{self, Command};
use pollis_bot::config::{self, AppDirKey, RuntimeConfig};
use pollis_bot::core_host::CoreHost;
use pollis_bot::host::PairTarget;
use pollis_bot::{app, app_cli, log};

fn main() -> ExitCode {
    // #2383: a packaged App carries its component and manifest in this file.
    let packaged = pollis_bot::package::embedded();
    let packaged_manifest = packaged.and_then(|a| pollis_app_manifest::Manifest::from_json(&a.manifest_json).ok());
    let invocation = match cli::parse_as(std::env::args().skip(1), packaged.is_some()) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("pollis-bot: {e} (see `--help`)");
            return ExitCode::from(2);
        }
    };
    match invocation.command {
        Command::Help => {
            println!("{}", cli::help_text_for(packaged_manifest.as_ref().map(|m| (m.name.as_str(), m.version.as_str()))));
            return ExitCode::SUCCESS;
        }
        Command::Version => {
            println!("{}", cli::version_text());
            return ExitCode::SUCCESS;
        }
        _ => {}
    }

    // Multi-thread: pollis-core's DB and keystore paths use spawn_blocking.
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("pollis-bot: starting the async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    let result = runtime.block_on(async {
        // `start` (and every command of a packaged App) keeps its installations in
        // the App's own data dir, so the App is read first when `start` names one.
        let started = match &invocation.command {
            Command::Start { artifact: Some(a), .. } => Some(app_cli::load_app(Some(a)).await?),
            Command::Start { artifact: None, .. } => Some(app_cli::load_app(None).await?),
            _ => None,
        };
        let key = match (&started, &packaged_manifest) {
            (Some(app), _) => Some(AppDirKey { name: app.manifest.name.clone(), development: app.developer_key.is_some() }),
            (None, Some(m)) => Some(AppDirKey { name: m.name.clone(), development: false }),
            (None, None) => None,
        };
        let data_dir = config::data_dir(invocation.data_dir.clone(), key.as_ref());
        dispatch(&data_dir, invocation.command, started).await
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log::failure("pollis-bot", format!("{e:#}"), "see the message above");
            ExitCode::FAILURE
        }
    }
}

async fn dispatch(data_dir: &std::path::Path, command: Command, started: Option<app_cli::LoadedApp>) -> anyhow::Result<()> {
    if let Command::Package { artifact, out, runtime } = &command {
        let (written, hash) = app_cli::package(artifact, out, runtime.as_deref()).await?;
        println!("Packaged {}
    App hash:  {hash}
Publish this file (and the App hash, so admins can compare). On macOS, sign it with your Developer ID first: see docs/bots/developer-guide.md.", written.display());
        return Ok(());
    }
    let config = RuntimeConfig::load(data_dir)?;
    // The core's own files (the keystore file, where there is no OS keychain) go in this data
    // dir, never the `pollis` app's: that file has no cross-process lock, so a runtime and the
    // desktop app, or two runtimes, must never share one.
    std::fs::create_dir_all(data_dir)?;
    pollis_core::set_data_dir_override(data_dir);
    let host = CoreHost::new(data_dir)?;
    match command {
        Command::Help | Command::Version | Command::Package { .. } => {}
        Command::Pair { name, artifact } => {
            let loaded = app_cli::load_app(artifact.as_deref()).await?;
            let target = PairTarget::NewBot { app: loaded.pairing_app() };
            app::pair(&host, data_dir, &config, target, name, loaded.app).await?;
            println!("Paired. Run it with `pollis-bot run` (or run the App again).");
        }
        Command::AddHost { bot_user_id, name, artifact } => {
            let loaded = app_cli::load_app(artifact.as_deref()).await?;
            app::pair(&host, data_dir, &config, PairTarget::ExistingBot { bot_user_id }, name, loaded.app).await?;
        }
        Command::Start { name, webhook, max_installations, once, .. } => {
            let loaded = started.ok_or_else(|| anyhow::anyhow!("no App to start"))?;
            let mut config = config;
            if let Some(max) = max_installations {
                config.max_installations = max;
            }
            let webhook = app::effective_webhook(&config, webhook);
            app::start(&host, data_dir, &config, &loaded, name, webhook, once).await?;
        }
        Command::Run { webhook, max_installations, once } => {
            let mut config = config;
            if let Some(max) = max_installations {
                config.max_installations = max;
            }
            let webhook = app::effective_webhook(&config, webhook);
            app::run(&host, data_dir, &config, webhook, once).await?;
        }
        Command::Post { installation_id, channel, text } => {
            let answer = app::post(&host, data_dir, &config, &installation_id, &channel, &text).await?;
            println!("{answer}");
        }
        Command::Status => print!("{}", app::status(data_dir, &config)?),
        Command::Forget { installation_id } => {
            app::forget(&host, data_dir, &installation_id).await?;
            println!("Installation {installation_id} removed from this host.");
        }
        Command::AppInstall { installation_id, artifact } => {
            let (_, hash) = app_cli::app_install(data_dir, &installation_id, &artifact).await?;
            println!("App set for installation {installation_id}.\n    App hash:  {hash}\nA group admin approves it on the bot's page in Pollis (Bots → the bot). Restart `pollis-bot run`; it runs once approved.");
        }
        Command::AppDevKey { key } => {
            let path = key.unwrap_or_else(|| app_cli::default_dev_key(data_dir));
            println!("Developer key: {}\n(kept in {}; an admin approves it for a development installation)", app_cli::dev_key(&path)?, path.display());
        }
        Command::AppSign { artifact, key } => {
            let key = key.unwrap_or_else(|| app_cli::default_dev_key(data_dir));
            let (sig, hash) = app_cli::sign(&artifact, &key)?;
            println!("Signed App hash {hash}: {}", sig.display());
        }
        Command::RotateSecret { installation_id } => {
            let secret = app::rotate_secret(&host, data_dir, &installation_id).await?;
            println!("New webhook secret for installation {installation_id} (shown once; restart `pollis-bot run` to use it):\n    {secret}");
        }
    }
    Ok(())
}
