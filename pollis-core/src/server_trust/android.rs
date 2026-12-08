//! Android's own trust store for a self-hosted server (#2400): the certificates under Settings →
//! Security → Trusted credentials, system and user-installed (where an organisation's CA lands,
//! by hand or by device management), read through `AndroidCAStore`.
//!
//! JVM system classes only, over the JavaVM `JNI_OnLoad` captured (`keystore.rs`), so the app
//! ships no extra Java and no network-security-config change: JavaScript networking in the app
//! keeps trusting exactly what it did. The chain is checked by the platform's
//! `X509TrustManagerExtensions.checkServerTrusted` (path building, validity, key usage); the
//! certificate's name is checked here, by rustls, since that call does not.

use std::sync::Arc;

use jni::objects::{JObject, JObjectArray, JValue};
use jni::JNIEnv;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, SignatureScheme};

/// Conscrypt requires an auth type but does not act on it for a server chain; rustls-platform-
/// verifier passes the same value.
const AUTH_TYPE: &str = "RSA";

#[derive(Debug)]
pub(super) struct AndroidVerifier {
    provider: Arc<CryptoProvider>,
}

impl AndroidVerifier {
    pub(super) fn new(provider: Arc<CryptoProvider>) -> Self {
        Self { provider }
    }
}

/// Why the platform refused, or could not be asked.
enum Refusal {
    /// `checkServerTrusted` threw: the chain does not lead to a trusted CA.
    Untrusted,
    /// A JNI step failed before the question was put.
    Jni(String),
}

/// For `with_local_frame`, whose own failure (frame push) is a JNI one.
impl From<jni::errors::Error> for Refusal {
    fn from(e: jni::errors::Error) -> Self {
        Refusal::Jni(format!("local frame: {e}"))
    }
}

fn jni_err(env: &mut JNIEnv, ctx: &str, e: jni::errors::Error) -> Refusal {
    // A pending exception must be cleared before the next JNI call on this thread.
    let _ = env.exception_clear();
    Refusal::Jni(format!("{ctx}: {e}"))
}

/// Ask Android whether `chain` (leaf first) leads to a CA it trusts, for `host`.
fn check_trusted(chain: &[&[u8]], host: &str) -> Result<(), Refusal> {
    let vm = crate::keystore::android_vm().map_err(|e| Refusal::Jni(e.to_string()))?;
    let mut env = vm.attach_current_thread().map_err(|e| Refusal::Jni(format!("attach: {e}")))?;
    // Local references are freed when the frame pops, so repeated handshakes do not grow the
    // thread's local reference table.
    env.with_local_frame(32, |env| -> Result<(), Refusal> { check_in_frame(env, chain, host) })
}

fn check_in_frame(env: &mut JNIEnv, chain: &[&[u8]], host: &str) -> Result<(), Refusal> {
    // KeyStore ks = KeyStore.getInstance("AndroidCAStore"); ks.load(null);
    let store_type = env.new_string("AndroidCAStore").map_err(|e| jni_err(env, "store str", e))?;
    let ks = env
        .call_static_method(
            "java/security/KeyStore",
            "getInstance",
            "(Ljava/lang/String;)Ljava/security/KeyStore;",
            &[JValue::Object(&store_type)],
        )
        .and_then(|v| v.l())
        .map_err(|e| jni_err(env, "KeyStore.getInstance", e))?;
    env.call_method(&ks, "load", "(Ljava/security/KeyStore$LoadStoreParameter;)V", &[JValue::Object(&JObject::null())])
        .map_err(|e| jni_err(env, "KeyStore.load", e))?;

    // TrustManagerFactory tmf = TrustManagerFactory.getInstance(getDefaultAlgorithm()); tmf.init(ks);
    let algorithm = env
        .call_static_method("javax/net/ssl/TrustManagerFactory", "getDefaultAlgorithm", "()Ljava/lang/String;", &[])
        .and_then(|v| v.l())
        .map_err(|e| jni_err(env, "getDefaultAlgorithm", e))?;
    let tmf = env
        .call_static_method(
            "javax/net/ssl/TrustManagerFactory",
            "getInstance",
            "(Ljava/lang/String;)Ljavax/net/ssl/TrustManagerFactory;",
            &[JValue::Object(&algorithm)],
        )
        .and_then(|v| v.l())
        .map_err(|e| jni_err(env, "TrustManagerFactory.getInstance", e))?;
    env.call_method(&tmf, "init", "(Ljava/security/KeyStore;)V", &[JValue::Object(&ks)])
        .map_err(|e| jni_err(env, "TrustManagerFactory.init", e))?;
    let managers: JObjectArray = env
        .call_method(&tmf, "getTrustManagers", "()[Ljavax/net/ssl/TrustManager;", &[])
        .and_then(|v| v.l())
        .map_err(|e| jni_err(env, "getTrustManagers", e))?
        .into();
    let manager = env
        .get_object_array_element(&managers, 0)
        .map_err(|e| jni_err(env, "trust manager", e))?;

    // X509Certificate[] certs = each DER through CertificateFactory("X.509").
    let x509 = env.new_string("X.509").map_err(|e| jni_err(env, "x509 str", e))?;
    let factory = env
        .call_static_method(
            "java/security/cert/CertificateFactory",
            "getInstance",
            "(Ljava/lang/String;)Ljava/security/cert/CertificateFactory;",
            &[JValue::Object(&x509)],
        )
        .and_then(|v| v.l())
        .map_err(|e| jni_err(env, "CertificateFactory.getInstance", e))?;
    let len = i32::try_from(chain.len()).map_err(|_| Refusal::Untrusted)?;
    let certs = env
        .new_object_array(len, "java/security/cert/X509Certificate", JObject::null())
        .map_err(|e| jni_err(env, "X509Certificate[]", e))?;
    for (i, der) in chain.iter().enumerate() {
        let bytes = env.byte_array_from_slice(der).map_err(|e| jni_err(env, "cert bytes", e))?;
        let input = env
            .new_object("java/io/ByteArrayInputStream", "([B)V", &[JValue::Object(&bytes)])
            .map_err(|e| jni_err(env, "ByteArrayInputStream", e))?;
        let cert = match env
            .call_method(
                &factory,
                "generateCertificate",
                "(Ljava/io/InputStream;)Ljava/security/cert/Certificate;",
                &[JValue::Object(&input)],
            )
            .and_then(|v| v.l())
        {
            Ok(cert) => cert,
            // A certificate Android cannot even parse is not one it trusts.
            Err(_) => {
                let _ = env.exception_clear();
                return Err(Refusal::Untrusted);
            }
        };
        env.set_object_array_element(&certs, i as i32, cert)
            .map_err(|e| jni_err(env, "set cert", e))?;
    }

    // new X509TrustManagerExtensions(tm).checkServerTrusted(certs, "RSA", host): throws when untrusted.
    let extensions = env
        .new_object(
            "android/net/http/X509TrustManagerExtensions",
            "(Ljavax/net/ssl/X509TrustManager;)V",
            &[JValue::Object(&manager)],
        )
        .map_err(|e| jni_err(env, "X509TrustManagerExtensions", e))?;
    let auth_type = env.new_string(AUTH_TYPE).map_err(|e| jni_err(env, "auth str", e))?;
    let host = env.new_string(host).map_err(|e| jni_err(env, "host str", e))?;
    let checked = env.call_method(
        &extensions,
        "checkServerTrusted",
        "([Ljava/security/cert/X509Certificate;Ljava/lang/String;Ljava/lang/String;)Ljava/util/List;",
        &[JValue::Object(&certs), JValue::Object(&auth_type), JValue::Object(&host)],
    );
    match checked {
        Ok(_) => Ok(()),
        Err(jni::errors::Error::JavaException) => {
            let _ = env.exception_clear();
            Err(Refusal::Untrusted)
        }
        Err(e) => Err(jni_err(env, "checkServerTrusted", e)),
    }
}

impl ServerCertVerifier for AndroidVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        // The name first, by rustls: the platform call below checks the chain, not the name.
        let parsed = rustls::server::ParsedCertificate::try_from(end_entity)?;
        rustls::client::verify_server_name(&parsed, server_name)?;
        let host = server_name.to_str();
        let chain: Vec<&[u8]> = std::iter::once(end_entity.as_ref())
            .chain(intermediates.iter().map(|c| c.as_ref()))
            .collect();
        match check_trusted(&chain, &host) {
            Ok(()) => Ok(ServerCertVerified::assertion()),
            Err(Refusal::Untrusted) => Err(rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer)),
            Err(Refusal::Jni(why)) => {
                crate::diag!("[server-trust] Android trust store unavailable: {why}");
                Err(rustls::Error::General("Android trust store unavailable".into()))
            }
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}
