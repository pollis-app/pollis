<!-- Pollis copy (#1846) of the upstream crate at openmls rev 34222ef632c87df58baaa7614c8a72ac235c5f07, the workspace pin. Its only changes are the dependency ports listed at the top of Cargo.toml; scripts/openmls-upstream-check.mjs compares it with upstream every month (#2307). -->

# Signature Keys for the Basic Credential

The basic credential in the MLS spec is only defined by its identity.
In practice the basic credential needs a key pair for signatures to be functional.
This crate implements a simple signature key pair for basic credential and
implements the `Signer` trait required by the OpenMLS APIs.
