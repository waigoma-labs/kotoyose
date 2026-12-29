use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    rc::Rc,
};

use tokio::sync::Notify;

use crate::frame::{Frame, MAX_TURN_RECORD, Operation};

const STREAM_FRAMES: usize = 4096;
const DATA_BYTES: usize = 8 * 1024 * 1024;
const PRIORITY_BYTES: usize = 2 * 1024 * 1024;
const PRIORITY_FRAMES: usize = 128;

#[derive(Default)]
struct Queues {
    lanes: HashMap<u32, VecDeque<Frame>>,
    rotation: VecDeque<u32>,
    bytes: usize,
    /// 送信待ちの turn の合計バイト数。画像が載ると 1 件で `DATA_BYTES` を超えるので、ほかの frame とは別に数える。
    turn_bytes: usize,
    priority: VecDeque<Frame>,
    priority_bytes: usize,
    data_enabled: bool,
    /// 送信待ちにある、コマンドの出力 frame の合計バイト数 (`push_capped` の上限の対象)。
    capped_bytes: usize,
}

fn is_turn(frame: &Frame) -> bool {
    Operation::start(&frame.envelope.kind) == Some(Operation::Turn)
}

impl Queues {
    /// `frame` を数える枠と、その上限。
    fn budget(&mut self, frame: &Frame) -> (&mut usize, usize) {
        if is_turn(frame) {
            (&mut self.turn_bytes, MAX_TURN_RECORD)
        } else {
            (&mut self.bytes, DATA_BYTES)
        }
    }

    fn taken(&mut self, frame: &Frame) {
        *self.budget(frame).0 -= frame.body.len();
        if is_capped(frame) {
            self.capped_bytes -= frame.body.len();
        }
    }
}

fn is_capped(frame: &Frame) -> bool {
    frame.envelope.kind == kotoyose_protocol::command::OUTPUT
}

#[derive(Clone, Default)]
pub struct Outbox(Rc<(RefCell<Queues>, Notify)>);

impl Outbox {
    pub fn enable_data(&self, enabled: bool) {
        self.0.0.borrow_mut().data_enabled = enabled;
        self.0.1.notify_one();
    }

    pub fn push(&self, frame: Frame) -> bool {
        let mut queues = self.0.0.borrow_mut();
        let size = frame.body.len();
        let id = frame.envelope.stream;
        let (used, limit) = queues.budget(&frame);
        if *used + size > limit
            || queues
                .lanes
                .get(&id)
                .is_some_and(|lane| lane.len() >= STREAM_FRAMES)
        {
            return false;
        }
        if !queues.lanes.contains_key(&id) {
            queues.rotation.push_back(id);
        }
        if is_capped(&frame) {
            queues.capped_bytes += size;
        }
        *queues.budget(&frame).0 += size;
        queues.lanes.entry(id).or_default().push_back(frame);
        self.0.1.notify_one();
        true
    }

    /// コマンドの出力 frame 用の `push`。コマンドの出力が送信待ちに占める合計が `cap` を超えるときは入れない
    /// (共有の送信待ちを埋めて、ほかの stream の frame を入らなくしないため)。
    pub fn push_capped(&self, frame: Frame, cap: usize) -> bool {
        if self.0.0.borrow().capped_bytes + frame.body.len() > cap {
            return false;
        }
        self.push(frame)
    }

    pub fn priority(&self, frame: Frame) -> bool {
        let mut queues = self.0.0.borrow_mut();
        let size = frame.body.len();
        if queues.priority.len() >= PRIORITY_FRAMES || queues.priority_bytes + size > PRIORITY_BYTES
        {
            return false;
        }
        queues.priority.push_back(frame);
        queues.priority_bytes += size;
        self.0.1.notify_one();
        true
    }

    pub fn clear_priority(&self) {
        let mut queues = self.0.0.borrow_mut();
        queues.priority.clear();
        queues.priority_bytes = 0;
    }

    pub fn start_pending(&self, id: u32) -> bool {
        self.0
            .0
            .borrow()
            .lanes
            .get(&id)
            .and_then(|lane| lane.front())
            .is_some_and(|frame| Operation::start(&frame.envelope.kind).is_some())
    }

    /// Returns whether the start was removed before the writer began sending it.
    pub fn discard(&self, id: u32) -> bool {
        let mut queues = self.0.0.borrow_mut();
        let Some(lane) = queues.lanes.remove(&id) else {
            return false;
        };
        for frame in &lane {
            queues.taken(frame);
        }
        queues.rotation.retain(|stream| *stream != id);
        lane.front()
            .is_some_and(|frame| Operation::start(&frame.envelope.kind).is_some())
    }

    fn pop(&self) -> Option<Frame> {
        let mut queues = self.0.0.borrow_mut();
        if let Some(frame) = queues.priority.pop_front() {
            queues.priority_bytes -= frame.body.len();
            return Some(frame);
        }
        if !queues.data_enabled {
            return None;
        }
        let id = queues.rotation.pop_front()?;
        let lane = queues.lanes.get_mut(&id).expect("rotating data lane");
        let frame = lane.pop_front().expect("nonempty data lane");
        if lane.is_empty() {
            queues.lanes.remove(&id);
        } else {
            queues.rotation.push_back(id);
        }
        queues.taken(&frame);
        Some(frame)
    }

    pub fn is_empty(&self) -> bool {
        let queues = self.0.0.borrow();
        queues.priority.is_empty() && queues.lanes.is_empty()
    }

    pub async fn next(&self) -> Frame {
        loop {
            if let Some(frame) = self.pop() {
                return frame;
            }
            self.0.1.notified().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn priority_rotation_and_discard() {
        let out = Outbox::default();
        assert!(out.push(Frame::new(1, "turn", json!({}))));
        assert!(out.push(Frame::new(1, "delta", json!({}))));
        assert!(out.push(Frame::new(2, "turn", json!({}))));
        assert!(out.priority(Frame::new(0, "heartbeat", json!({}))));
        assert_eq!(out.pop().unwrap().envelope.stream, 0);
        assert!(out.pop().is_none());
        out.enable_data(true);
        assert_eq!(out.pop().unwrap().envelope.kind, "turn");
        assert!(out.discard(2));
        assert_eq!(out.pop().unwrap().envelope.kind, "delta");
        assert!(out.pop().is_none());
        assert_eq!(out.0.0.borrow().bytes, 0);
    }

    #[test]
    fn a_turn_with_many_images_fits_and_leaves_room_for_other_frames() {
        let out = Outbox::default();
        let turn = |id, bytes| Frame::new(id, "turn", json!({"image": "x".repeat(bytes)}));
        assert!(out.push(turn(1, 3 * DATA_BYTES)));
        assert!(out.push(turn(2, 3 * DATA_BYTES)));
        assert!(!out.push(turn(3, 3 * DATA_BYTES)));
        assert!(out.push(Frame::new(4, "permission_response", json!({}))));
        out.enable_data(true);
        assert_eq!(out.pop().unwrap().envelope.stream, 1);
        out.discard(2);
        assert!(out.push(turn(3, 3 * DATA_BYTES)));
        out.discard(3);
        out.discard(4);
        let queues = out.0.0.borrow();
        assert_eq!((queues.bytes, queues.turn_bytes), (0, 0));
    }

    #[test]
    fn overflow_keeps_priority_and_other_lanes_available() {
        let out = Outbox::default();
        for _ in 0..STREAM_FRAMES {
            assert!(out.push(Frame::new(1, "delta", json!({}))));
        }
        assert!(!out.push(Frame::new(1, "delta", json!({}))));
        out.discard(1);
        let data = json!({"text":"x".repeat(crate::frame::MAX_RECORD - 80)});
        for id in 2..=9 {
            assert!(out.push(Frame::new(id, "delta", data.clone())));
        }
        assert!(!out.push(Frame::new(10, "delta", data)));
        assert!(out.priority(Frame::new(1, "error", json!({}))));
        assert_eq!(out.pop().unwrap().envelope.kind, "error");
        out.discard(2);
        assert!(out.push(Frame::new(10, "delta", json!({}))));
    }

    #[test]
    fn command_output_has_its_own_cap_so_other_streams_still_fit() {
        let out = Outbox::default();
        out.enable_data(true);
        let chunk = json!({"data":"x".repeat(100 * 1024)});
        let cap = 512 * 1024;
        let mut accepted = 0;
        while out.push_capped(Frame::new(1, "command_output", chunk.clone()), cap) {
            accepted += 1;
        }
        assert!((4..=6).contains(&accepted), "{accepted}");
        // 上限に達しても、ほかの stream の frame は入る (共有の枠は残っている)。
        let delta = json!({"text":"y".repeat(100 * 1024)});
        for _ in 0..20 {
            assert!(out.push(Frame::new(2, "delta", delta.clone())));
        }
        // 送り出すと、コマンドの出力の枠は空く。破棄しても同じ。
        assert_eq!(out.pop().unwrap().envelope.kind, "command_output");
        assert!(out.push_capped(Frame::new(1, "command_output", chunk.clone()), cap));
        assert!(!out.push_capped(Frame::new(1, "command_output", chunk.clone()), cap));
        out.discard(1);
        assert_eq!(out.0.0.borrow().capped_bytes, 0);
        assert!(out.push_capped(Frame::new(1, "command_output", chunk), cap));
    }
}
