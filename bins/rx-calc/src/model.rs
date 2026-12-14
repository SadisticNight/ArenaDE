use std::fmt::Write;

use core_arena::{FixedSlotArena, InlineStr};

use crate::expression::{evaluate, Error};

pub const HISTORY_LEN: usize = 8;
const EDIT_DEPTH: usize = 16;
type Expression = InlineStr<96>;

#[derive(Clone, Copy, Default, PartialEq)]
pub struct Entry {
    pub expression: Expression,
    pub cursor: usize,
    pub result: Option<Result<f64, Error>>,
}

impl Entry {
    pub fn shown(self) -> Expression {
        match self.result {
            Some(Ok(value)) => number(value, true),
            _ => self.expression,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Calculation {
    pub expression: Expression,
    pub value: f64,
    sequence: u64,
}

#[derive(Default)]
struct EditStack {
    entries: [Entry; EDIT_DEPTH],
    count: usize,
}

impl EditStack {
    fn push(&mut self, entry: Entry) {
        if self.count == EDIT_DEPTH {
            self.entries.copy_within(1.., 0);
            self.count -= 1;
        }
        self.entries[self.count] = entry;
        self.count += 1;
    }

    fn pop(&mut self) -> Option<Entry> {
        self.count = self.count.checked_sub(1)?;
        Some(self.entries[self.count])
    }
}

#[derive(Default)]
pub struct Calculator {
    pub entry: Entry,
    pub history: FixedSlotArena<Calculation, HISTORY_LEN>,
    past: EditStack,
    future: EditStack,
    sequence: u64,
}

impl Calculator {
    fn edit(&mut self, next: Entry) {
        if self.entry != next {
            self.past.push(self.entry);
            self.future.count = 0;
            self.entry = next;
        }
    }

    pub fn can_undo(&self) -> bool {
        self.past.count != 0
    }

    pub fn can_redo(&self) -> bool {
        self.future.count != 0
    }

    pub fn undo(&mut self) {
        if let Some(entry) = self.past.pop() {
            self.future.push(self.entry);
            self.entry = entry;
        }
    }

    pub fn redo(&mut self) {
        if let Some(entry) = self.future.pop() {
            self.past.push(self.entry);
            self.entry = entry;
        }
    }

    pub fn clear(&mut self) {
        self.edit(Entry::default());
    }

    pub fn clear_history(&mut self) {
        self.history.clear();
    }

    pub fn newest(&self, offset: usize) -> Option<Calculation> {
        let sequence = self.sequence.checked_sub(offset as u64 + 1)?;
        self.history
            .iter()
            .find_map(|(_, entry)| (entry.sequence == sequence).then_some(*entry))
    }

    pub fn recall(&mut self, expression: Expression) {
        self.edit(Entry {
            expression,
            cursor: expression.len(),
            result: None,
        });
    }

    pub fn solve(&mut self) -> bool {
        if self.entry.expression.is_empty() || matches!(self.entry.result, Some(Ok(_))) {
            return false;
        }
        let result = evaluate(self.entry.expression.as_str());
        if let Ok(value) = result {
            let oldest =
                (self.history.len() == HISTORY_LEN).then(|| self.sequence - HISTORY_LEN as u64);
            if let Some(sequence) = oldest {
                let id = self
                    .history
                    .iter()
                    .find_map(|(id, row)| (row.sequence == sequence).then_some(id));
                if let Some(id) = id {
                    self.history.remove(id);
                }
            }
            self.history.insert(Calculation {
                expression: self.entry.expression,
                value,
                sequence: self.sequence,
            });
            self.sequence += 1;
        }
        self.edit(Entry {
            result: Some(result),
            ..self.entry
        });
        result.is_ok()
    }

    pub fn move_cursor(&mut self, cursor: usize) {
        if matches!(self.entry.result, Some(Ok(_))) {
            self.recall(self.entry.shown());
        }
        self.entry.cursor = cursor.min(self.entry.expression.len());
    }

    pub fn delete(&mut self, backspace: bool) {
        let mut next = self.entry;
        if matches!(next.result, Some(Ok(_))) {
            next.expression = next.shown();
            next.cursor = next.expression.len();
        }
        let at = next.cursor;
        let start = if backspace { at.saturating_sub(1) } else { at };
        let end = if backspace {
            at
        } else {
            (at + 1).min(next.expression.len())
        };
        if start == end {
            return;
        }
        let source = next.expression;
        next.expression = InlineStr::from_str_truncate(&source.as_str()[..start]);
        next.expression.push_str_truncate(&source.as_str()[end..]);
        next.cursor = start;
        next.result = None;
        self.edit(next);
    }

    pub fn insert(&mut self, token: &str, chain: bool) {
        let mut next = self.entry;
        if let Some(Ok(value)) = next.result {
            next.expression = if chain {
                number(value, false)
            } else {
                InlineStr::new()
            };
            next.cursor = next.expression.len();
        }
        if next.expression.len() + token.len() > next.expression.capacity() {
            return;
        }
        let source = next.expression;
        next.expression = InlineStr::from_str_truncate(&source.as_str()[..next.cursor]);
        next.expression.push_str_truncate(token);
        next.expression
            .push_str_truncate(&source.as_str()[next.cursor..]);
        next.cursor += token.len();
        next.result = None;
        self.edit(next);
    }

    pub fn parentheses(&mut self) {
        let prefix = &self.entry.expression.as_str()[..self.entry.cursor];
        let mut depth = 0u32;
        for ch in prefix.bytes() {
            if ch == b'(' {
                depth += 1;
            } else if ch == b')' {
                depth = depth.saturating_sub(1);
            }
        }
        let can_close = prefix
            .trim_end()
            .ends_with(|ch: char| ch.is_ascii_alphanumeric() || matches!(ch, ')' | '%' | '!'));
        if depth > 0 && can_close && !matches!(self.entry.result, Some(Ok(_))) {
            self.insert(")", false);
        } else {
            self.insert("(", false);
        }
    }
}

pub fn number(value: f64, display: bool) -> Expression {
    let mut output = Expression::new();
    if value == 0.0 {
        output.push_char('0');
    } else if !display {
        if (1e-8..1e12).contains(&value.abs()) {
            let _ = write!(output, "{value}");
        } else {
            let _ = write!(output, "{value:e}");
        }
    } else if (1e-8..1e12).contains(&value.abs()) {
        let _ = write!(output, "{value:.9}");
        while output.as_str().ends_with('0') {
            output.pop_char();
        }
        if output.as_str().ends_with('.') {
            output.pop_char();
        }
    } else {
        let _ = write!(output, "{value:.9e}");
    }
    output
}
