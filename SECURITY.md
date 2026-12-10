# Security

Report a vulnerability privately, through GitHub's "Report a vulnerability"
button on the repository's Security tab. Please don't open a public issue for
it.

cases is pre-release (0.0.x alphas). Fixes go into the next release; older
releases are not patched.

## TLS

The hosted client (`cases-store-remote` with its `hosted` feature, and the
cli's `remote` feature) uses rustls with the ring crypto provider, by choice:
it keeps the build free of aws-lc-rs and its C toolchain. rustls deprecates
ring's provider because it has no post-quantum key exchange, so these
connections use classical key exchange (X25519, ECDHE) only. A release built
without `remote` has no TLS at all.
