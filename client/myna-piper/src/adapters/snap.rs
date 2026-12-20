//! What a snap adds to `provider.env`: its name for `--provider-id` to
//! default to, and the identity lines daemons of earlier releases read.

/// The provider id under snap confinement.
pub(crate) fn provider_id() -> Option<String> {
    std::env::var("SNAP_NAME")
        .ok()
        .filter(|name| !name.is_empty())
}

/// `SNAP_NAME` and `SNAP_INSTANCE_NAME`, when running as a snap.
pub(crate) fn legacy_fields() -> Vec<(String, String)> {
    let Some(name) = provider_id() else {
        return Vec::new();
    };
    let instance = std::env::var("SNAP_INSTANCE_NAME")
        .ok()
        .filter(|i| !i.is_empty())
        .unwrap_or_else(|| name.clone());
    vec![
        ("SNAP_NAME".to_owned(), name),
        ("SNAP_INSTANCE_NAME".to_owned(), instance),
    ]
}
