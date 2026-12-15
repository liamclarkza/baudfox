//! Which devices are in use. Systems have one link to a device for the whole program, so a second connection to the
//! same device would be cut off by the end of the first.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::timeout;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Use {
    /// Being connected or disconnected, which ends by itself.
    Changing,
    Open,
}

type Table = HashMap<String, Use>;

/// The devices in use, by an id that is the same for everyone who means the same device.
#[derive(Clone, Default)]
pub(super) struct Claims(Arc<watch::Sender<Table>>);

/// The right to connect to a device. Dropping it lets the next one have it.
pub(super) struct Claim {
    claims: Claims,
    id: String,
}

/// The device has an open connection already.
#[derive(Debug)]
pub(super) struct InUse;

impl Claims {
    /// Waits while the device is being connected or disconnected by someone else, however long that takes.
    pub async fn claim(&self, id: &str) -> Result<Claim, InUse> {
        /// For a connection that is about to be closed, or that nobody waits for any more.
        const GRACE: Duration = Duration::from_secs(1);

        let is_open = |table: &Table| table.get(id) == Some(&Use::Open);
        let mut changes = self.0.subscribe();
        loop {
            if self.take(id) {
                return Ok(Claim { claims: self.clone(), id: id.into() });
            }
            let open = is_open(&changes.borrow());
            if !open {
                let _ = changes.wait_for(|table| !table.contains_key(id) || is_open(table)).await;
            } else if timeout(GRACE, changes.wait_for(|table| !is_open(table))).await.is_err() {
                return Err(InUse);
            }
        }
    }

    fn take(&self, id: &str) -> bool {
        self.0.send_if_modified(|table| {
            let free = !table.contains_key(id);
            if free {
                table.insert(id.into(), Use::Changing);
            }
            free
        })
    }
}

impl Claim {
    pub fn opened(&self) {
        self.set(Use::Open);
    }

    pub fn closing(&self) {
        self.set(Use::Changing);
    }

    fn set(&self, state: Use) {
        self.claims.0.send_modify(|table| {
            table.insert(self.id.clone(), state);
        });
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.claims.0.send_modify(|table| {
            table.remove(&self.id);
        });
    }
}
