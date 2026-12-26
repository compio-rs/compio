use std::{collections::VecDeque, io};

use super::*;

#[derive(Debug)]
pub(in crate::sys) struct BufControl {
    queue: VecDeque<u16>,
}

impl BufControl {
    pub fn new(bufs: &[Slot]) -> Self {
        assert!(bufs.len() < u16::MAX as _);
        Self {
            queue: bufs.iter().enumerate().map(|(id, _)| id as u16).collect(),
        }
    }

    pub fn pop(&mut self) -> io::Result<u16> {
        self.queue
            .pop_front()
            .ok_or_else(crate::buffer_pool::Exhausted::error)
    }

    pub fn reset(&mut self, buffer_id: u16) {
        self.queue.push_back(buffer_id);
    }
}
