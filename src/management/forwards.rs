use super::{new_id, Error, Management, Resource};
use crate::model::{Forward, NewForward};

fn build_forward(input: NewForward, id: String) -> Result<Forward, Error> {
    let listen_port = input.listen_port.unwrap_or(input.target_port);
    if !matches!(input.protocol.as_str(), "tcp" | "udp")
        || input.target_port == 0
        || listen_port == 0
    {
        return Err(Error::InvalidForward);
    }
    Ok(Forward {
        id,
        name: input.name,
        protocol: input.protocol,
        target_peer_id: input.target_peer_id,
        listen_port,
        target_port: input.target_port,
        allowed_group_ids: input.allowed_group_ids,
    })
}

impl Management {
    pub async fn create_forward(&self, input: NewForward) -> Result<Forward, Error> {
        let mut forward = build_forward(input, new_id())?;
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
        input: NewForward,
    ) -> Result<Forward, Error> {
        let mut forward = build_forward(input, id)?;
        self.edit(Resource::Forward, |store| {
            let revision = store.update_forward(&mut forward, expected)?;
            Ok((forward, revision))
        })
        .await
    }
}
