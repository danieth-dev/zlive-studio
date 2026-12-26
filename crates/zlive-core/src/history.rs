use std::collections::VecDeque;

/// Bounded snapshot Undo/Redo stack with transaction support for continuous drag/slider gestures.
#[derive(Debug, Clone)]
pub struct UndoStack<T> {
    undo: VecDeque<T>,
    redo: Vec<T>,
    max_depth: usize,
    pending_before: Option<T>,
}

impl<T: Clone + PartialEq> UndoStack<T> {
    pub fn new(max_depth: usize) -> Self {
        Self {
            undo: VecDeque::with_capacity(max_depth),
            redo: Vec::new(),
            max_depth: max_depth.max(1),
            pending_before: None,
        }
    }

    pub fn push_snapshot(&mut self, before_state: T) {
        if self.undo.back() == Some(&before_state) {
            return;
        }
        if self.undo.len() >= self.max_depth {
            self.undo.pop_front();
        }
        self.undo.push_back(before_state);
        self.redo.clear();
    }

    /// Starts a grouped edit (e.g. dragging a layer across many frames) if none is active.
    pub fn begin_transaction(&mut self, before_state: &T) {
        if self.pending_before.is_none() {
            self.pending_before = Some(before_state.clone());
        }
    }

    /// Commits a grouped edit if the final state differs from the starting state.
    pub fn commit_transaction(&mut self, after_state: &T) {
        if let Some(before) = self.pending_before.take()
            && &before != after_state
        {
            self.push_snapshot(before);
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self, current: &mut T) -> bool {
        self.pending_before = None;
        if let Some(prev) = self.undo.pop_back() {
            let cur = std::mem::replace(current, prev);
            self.redo.push(cur);
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self, current: &mut T) -> bool {
        self.pending_before = None;
        if let Some(next) = self.redo.pop() {
            let cur = std::mem::replace(current, next);
            if self.undo.len() >= self.max_depth {
                self.undo.pop_front();
            }
            self.undo.push_back(cur);
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transaction_coalesces_drag_edits_into_single_undo() {
        let mut stack = UndoStack::new(16);
        let mut val = 10;

        stack.begin_transaction(&val);
        val = 15;
        stack.begin_transaction(&val);
        val = 40;
        stack.commit_transaction(&val);

        assert!(stack.can_undo());
        assert!(!stack.can_redo());

        assert!(stack.undo(&mut val));
        assert_eq!(val, 10);
        assert!(stack.can_redo());

        assert!(stack.redo(&mut val));
        assert_eq!(val, 40);
    }
}
