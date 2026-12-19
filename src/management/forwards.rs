use super::{new_id, Error, Management, Resource};
use crate::model::{Forward, ForwardAccess};

pub struct ForwardDraft {
    pub name: String,
    pub protocol: String,
    pub target_peer_id: String,
    pub listen_port: Option<u16>,
    pub target_port: u16,
    pub allowed_group_ids: ForwardAccess,
}

impl ForwardDraft {
    fn build(self, id: String) -> Result<Forward, Error> {
        let listen_port = self.listen_port.unwrap_or(self.target_port);
        if !matches!(self.protocol.as_str(), "tcp" | "udp")
            || self.target_port == 0
            || listen_port == 0
        {
            return Err(Error::InvalidForward);
        }
        Ok(Forward {
            id,
            name: self.name,
            protocol: self.protocol,
            target_peer_id: self.target_peer_id,
            listen_port,
            target_port: self.target_port,
            allowed_group_ids: self.allowed_group_ids,
        })
    }
}

impl Management {
    pub async fn create_forward(&self, draft: ForwardDraft) -> Result<Forward, Error> {
        let mut forward = draft.build(new_id())?;
        self.edit(Resource::Forward, |store| {
            let revision = store.create_forward(&mut forward)?;
            Ok((forward, revision))
        })
        .await
    }

    pub async fn update_forward(
        &self,
        id: String,
        expected: i64,
        draft: ForwardDraft,
    ) -> Result<Forward, Error> {
        let mut forward = draft.build(id)?;
        self.edit(Resource::Forward, |store| {
            let revision = store.update_forward(&mut forward, expected)?;
            Ok((forward, revision))
        })
        .await
    }
}
