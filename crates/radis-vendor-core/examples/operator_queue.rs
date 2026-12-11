//! External adapter example using only the public trait and data types.
use radis_core::Group;
use radis_vendor_core::{
    ProviderKey, PurgeFuture, PurgeOutcome, PurgeRequest, Rejection, VendorAdapter,
};
use std::sync::mpsc::{SyncSender, sync_channel};

struct OperatorQueue {
    origin: &'static str,
    sender: SyncSender<Vec<ProviderKey>>,
}

impl VendorAdapter for OperatorQueue {
    fn name(&self) -> &'static str {
        "operator-queue"
    }

    fn verified_against_real_account(&self) -> bool {
        false
    }

    fn purge<'a>(&'a self, request: PurgeRequest<'a>) -> PurgeFuture<'a> {
        Box::pin(async move {
            if request.origin != self.origin || request.groups.is_empty() {
                return PurgeOutcome::Rejected(Rejection::RefusedLocally {
                    reason: "unknown origin or empty selection".into(),
                });
            }
            let keys = request
                .groups
                .iter()
                .map(|group| ProviderKey::v1(self.origin, group))
                .collect();
            match self.sender.try_send(keys) {
                Ok(()) => PurgeOutcome::Accepted {
                    detail: Some("accepted by the local demonstration worker".into()),
                    provider_reference: None,
                },
                Err(_) => PurgeOutcome::Rejected(Rejection::RefusedLocally {
                    reason: "the local worker cannot accept the event".into(),
                }),
            }
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let (sender, receiver) = sync_channel(1);
    let adapter = OperatorQueue {
        origin: "https://shop.example",
        sender,
    };
    let groups = [Group::new("product:42").unwrap()];
    let request = || PurgeRequest {
        origin: adapter.origin,
        groups: &groups,
    };
    assert!(matches!(
        adapter.purge(request()).await,
        PurgeOutcome::Accepted { .. }
    ));
    let queued = receiver.recv().unwrap();
    assert_eq!(queued, [ProviderKey::v1(adapter.origin, &groups[0])]);
    println!("Local worker received {}", queued[0].as_str());
    drop(receiver);
    assert!(matches!(
        adapter.purge(request()).await,
        PurgeOutcome::Rejected(_)
    ));
}
