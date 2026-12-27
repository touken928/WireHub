//! Bounded retries. The dataplane validates route provenance and owns all flow reservations.
use super::RouteStamp;
use crate::kernel::packet::Packet;
use std::{collections::VecDeque, time::Instant};

pub(super) const PENDING_LIMIT: usize = 256;
pub(super) const PENDING_BYTES: usize = 1024 * 1024;

pub(super) struct PendingPacket {
    pub(super) packet: Packet<'static>,
    pub(super) stamp: RouteStamp,
    pub(super) deadline: Instant,
}

#[derive(Default)]
pub(super) struct PendingQueue {
    entries: VecDeque<PendingPacket>,
    bytes: usize,
}

impl PendingPacket {
    fn size(&self) -> usize {
        self.packet.bytes().len()
    }
}

impl PendingQueue {
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }
    #[cfg(test)]
    pub(super) fn bytes(&self) -> usize {
        self.bytes
    }
    #[cfg(test)]
    pub(super) fn iter(&self) -> impl Iterator<Item = &PendingPacket> {
        self.entries.iter()
    }

    pub(super) fn enqueue(&mut self, item: PendingPacket) {
        let size = item.size();
        if self.entries.len() < PENDING_LIMIT && self.bytes.saturating_add(size) <= PENDING_BYTES {
            self.bytes += size;
            self.entries.push_back(item);
        }
    }

    pub(super) fn retain(&mut self, keep: impl Fn(&PendingPacket) -> bool) {
        self.entries.retain(|item| {
            if keep(item) {
                return true;
            }
            self.bytes -= item.size();
            false
        });
    }

    // Every visited entry consumes scan budget, including expired and unrelated packets.
    pub(super) fn next_retry(
        &mut self,
        remaining: &mut usize,
        now: Instant,
        target: Option<&str>,
    ) -> Option<PendingPacket> {
        while *remaining > 0 {
            let item = self.entries.pop_front()?;
            *remaining -= 1;
            if item.deadline > now && target.is_some_and(|id| item.stamp.target_id.as_ref() != id) {
                self.entries.push_back(item);
                continue;
            }
            self.bytes -= item.size();
            if item.deadline > now {
                return Some(item);
            }
        }
        None
    }
}
