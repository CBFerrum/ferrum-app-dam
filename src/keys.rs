//! The handle on the vault the registration gave this app: what a call through the gate needs.

use ferrum_kernel::vault::Vault;
use ferrum_kernel::{Error, Result};
use std::sync::RwLock;

static VAULT: RwLock<Option<Vault>> = RwLock::new(None);

/// Keeps the handle the registration gave this app.
// ponytail: the last registration's handle serves the whole process (`ferrum start` sets the server up twice and serves
// with the second); keep it in what is registered if one process ever serves two kernels at once.
pub(crate) fn remember(v: Vault) {
    *VAULT.write().unwrap_or_else(|e| e.into_inner()) = Some(v);
}

pub(crate) fn handle() -> Result<Vault> {
    VAULT.read().unwrap_or_else(|e| e.into_inner()).clone().ok_or_else(|| Error::Unavailable("Digital Assets was registered without its vault handle".into()))
}
