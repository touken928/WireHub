use super::*;

impl Management {
    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn kernel(&self) -> &KernelHandle {
        &self.kernel
    }
}

use crate::kernel::{test_harness, ReloadError};

#[tokio::test]
async fn management_distinguishes_rejected_write_from_unconfirmed_commit() {
    let store = Arc::new(Store::open(":memory:").unwrap());
    store.bind_test_identity();
    let (handle, mut commands) = test_harness();
    let service = Management::new(store.clone(), handle, String::new());
    assert!(matches!(
        service.create_group("first").await,
        Err(Error::Write(WriteError::SetupRequired))
    ));
    commands.assert_idle();
    let before = store.revision().unwrap();
    let setup = service.setup("10.77.0.0/24", "hub.example:51820", 25);
    let (result, ()) = tokio::join!(setup, async {
        commands
            .recv()
            .await
            .unwrap()
            .respond(Err(ReloadError::Rejected));
    });
    assert!(matches!(result,Err(Error::Unconfirmed(revision)) if revision==before+1));
    assert_eq!(service.configuration().unwrap().revision, before + 1);
    assert!(matches!(
        service.setup("10.77.0.0/24", "hub.example:51820", 25).await,
        Err(Error::Write(WriteError::AlreadyConfigured))
    ));
    commands.assert_idle();
}
