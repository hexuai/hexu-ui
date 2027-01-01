//! What was asked about the pointer while something was painted.

use std::cell::RefCell;

use crate::{CursorIcon, Id, Rect};

/// Tells a caller that keeps what it painted over frames when it would look different, see
/// [`PointerReads::replace`].
#[derive(Clone, Debug, Default)]
pub struct PointerReads {
    /// The widgets that were asked whether the pointer is over them.
    pub widgets: Vec<Id>,

    /// The cursors in the order they were set, with the widget that has to be hovered for it. These widgets
    /// are not in `widgets`.
    pub cursors: Vec<(Option<Id>, CursorIcon)>,

    /// The areas on the screen that were asked whether the pointer is in them.
    pub rects: Vec<Rect>,

    /// The areas in which any movement of the pointer counts.
    pub moves: Vec<Rect>,
}

thread_local! {
    static READS: RefCell<Option<PointerReads>> = const { RefCell::new(None) };
}

impl PointerReads {
    /// Records into `reads` what this thread asks from now on. Returns what it recorded into before.
    pub fn replace(reads: Option<Self>) -> Option<Self> {
        READS.replace(reads)
    }

    /// Adds to what is recorded, if anything is.
    pub fn note(note: impl FnOnce(&mut Self)) {
        READS.with_borrow_mut(|reads| {
            if let Some(reads) = reads {
                note(reads);
            }
        });
    }

    pub(crate) fn widget(id: Id) {
        Self::note(|reads| {
            if reads.widgets.last() != Some(&id) {
                reads.widgets.push(id);
            }
        });
    }
}
