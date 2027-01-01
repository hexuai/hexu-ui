//! Incremental diff stream decoder (`packages/protocol/src/binary-frames/diff.ts`):
//! file headers arrive first, followed by incremental hunk batches.

use crate::protocol::{DiffCompare, DiffHunk, DiffLine, ParsedDiffFile, build_release_subscription};
use std::borrow::Cow;

pub(crate) const PREFETCH_DIFF_BYTES: usize = 64 * 1024;
pub(crate) const PREFETCH_DIFF_LINES: usize = 512;

/// Tests the same bounded input for streamed file diffs and tool edits.
pub(crate) fn prefetchable_diff_lines<'a>(lines: impl Iterator<Item = &'a str>) -> bool {
    let mut bytes = 0;
    for (i, line) in lines.enumerate() {
        if i >= PREFETCH_DIFF_LINES
            || line.len() > crate::diff_highlight::MAX_WRAPPED_DIFF_LINE_BYTES
            || line.contains('\0')
        {
            return false;
        }
        bytes += line.len();
        if bytes > PREFETCH_DIFF_BYTES {
            return false;
        }
    }
    true
}

pub(crate) fn prefetchable_file(file: &ParsedDiffFile) -> bool {
    !file.is_loading()
        && !file.is_binary
        && !file.hunks.is_empty()
        && file.path.len() <= 4096
        && file.hunks.len() <= PREFETCH_DIFF_LINES
        && prefetchable_diff_lines(
            file.hunks
                .iter()
                .flat_map(|h| h.lines.iter().map(|l| l.content.as_str())),
        )
}

pub const MALFORMED_DIFF: &str = "The daemon sent changes that cannot be read";

const BEGIN: u8 = 0x40;
const BODIES: u8 = 0x41;
const END: u8 = 0x42;
const VERSION: u8 = 1;

/// The changes of one folder, on their way from the daemon.
#[derive(Debug)]
pub struct DiffRead {
    pub request_id: String,
    pub cwd: String,
    pub compare: DiffCompare,
    pub ignore_whitespace: bool,
    pub epoch: u64,
    /// The number on the frames and the subscription they come from, once the daemon has told them.
    stream: Option<(u8, String)>,
    /// The daemon starts over with a higher one when a file changes while it reads.
    revision: u64,
    /// Last completed revision, used to recognize incremental `BEGIN` deltas.
    committed: u64,
}

/// What a frame adds to what can be shown.
#[derive(Debug)]
pub enum DiffProgress {
    /// File headers for a revision. When `incremental` is true, entries not marked `LOADING`
    /// reuse hunks from the previous committed revision.
    Listed {
        files: Vec<ParsedDiffFile>,
        incremental: bool,
    },
    /// Incremental file hunks ready to display immediately.
    Bodies(Vec<(String, Vec<DiffHunk>)>),
    /// Revision finished; `omitted` paths exceeded the daemon size budget.
    Finished {
        omitted: Vec<String>,
        error: Option<String>,
    },
}

impl DiffRead {
    pub fn new(
        request_id: String,
        cwd: String,
        compare: DiffCompare,
        ignore_whitespace: bool,
        epoch: u64,
    ) -> Self {
        Self {
            request_id,
            cwd,
            compare,
            ignore_whitespace,
            epoch,
            stream: None,
            revision: 0,
            committed: 0,
        }
    }

    pub fn started(&mut self, slot: u8, subscription_id: String) {
        self.stream = Some((slot, subscription_id));
    }

    /// The message that stops the daemon from sending more, if it has begun.
    pub fn release(&self, request_id: &str) -> Option<String> {
        let (_, subscription_id) = self.stream.as_ref()?;
        Some(build_release_subscription(request_id, subscription_id))
    }

    /// Takes a frame. One that belongs to something else is ignored.
    pub fn receive(&mut self, frame: &[u8]) -> Option<DiffProgress> {
        let &[opcode @ (BEGIN | BODIES | END), slot, version, ref rest @ ..] = frame else {
            return None;
        };
        if self.stream.as_ref().is_none_or(|(own, _)| *own != slot) {
            return None;
        }
        let progress = if version == VERSION { self.read(opcode, Reader(rest)) } else { None };
        progress.unwrap_or_else(|| {
            let error = MALFORMED_DIFF.to_owned();
            Some(DiffProgress::Finished {
                omitted: Vec::new(),
                error: Some(error),
            })
        })
    }

    /// `None` for a malformed frame.
    fn read(&mut self, opcode: u8, mut frame: Reader) -> Option<Option<DiffProgress>> {
        let revision = frame.uint()?;
        if opcode == BEGIN {
            self.revision = revision;
            let base_revision = frame.uint()?;
            let incremental = base_revision != 0 && base_revision == self.committed;
            for _ in 0..3 {
                frame.text()?;
            }
            let files = frame.list(|r| r.entry(incremental))?;
            return Some(Some(DiffProgress::Listed { files, incremental }));
        }
        if revision != self.revision {
            return Some(None);
        }
        if opcode == BODIES {
            let bodies =
                frame.list(|frame| Some((frame.text()?, frame.list(Reader::hunk)?)))?;
            if bodies.is_empty() {
                return Some(None);
            }
            return Some(Some(DiffProgress::Bodies(bodies)));
        }
        frame.byte()?;
        let omitted = frame.list(Reader::text)?;
        let failed = frame.byte()? != 0;
        let message = frame.text()?;
        if !failed {
            self.committed = self.revision;
        }
        Some(Some(DiffProgress::Finished {
            omitted,
            error: failed.then_some(message),
        }))
    }
}

/// What is left of a frame. Everything it reads is `None` past the end.
struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn byte(&mut self) -> Option<u8> {
        let (&first, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(first)
    }

    /// Seven bits a byte, the lowest first.
    fn uint(&mut self) -> Option<u64> {
        let mut value = 0;
        for shift in (0..56).step_by(7) {
            let byte = self.byte()?;
            value |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return Some(value);
            }
        }
        None
    }

    fn number(&mut self) -> Option<u32> {
        Some(u32::try_from(self.uint()?).unwrap_or(u32::MAX))
    }

    fn text(&mut self) -> Option<String> {
        let size = usize::try_from(self.uint()?).ok()?;
        let (text, rest) = self.0.split_at_checked(size)?;
        self.0 = rest;
        Some(std::str::from_utf8(text).ok()?.to_owned())
    }

    fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        let count = usize::try_from(self.uint()?).ok()?;
        // Every item takes at least a byte.
        if count > self.0.len() {
            return None;
        }
        let mut out = Vec::with_capacity(count.min(4096));
        for _ in 0..count {
            out.push(item(self)?);
        }
        Some(out)
    }

    fn entry(&mut self, incremental: bool) -> Option<ParsedDiffFile> {
        let path = self.text()?;
        let old = self.text()?;
        let old_path = (!old.is_empty()).then_some(old);
        let change = self.byte()?;
        let is_binary = self.byte()? == 1;
        let (additions, deletions) = (self.number()?, self.number()?);
        let has_body = self.byte()? != 0;
        let status = if is_binary {
            Some("binary".to_owned())
        } else if has_body || !incremental {
            Some(ParsedDiffFile::LOADING.to_owned())
        } else {
            None
        };
        Some(ParsedDiffFile {
            path,
            old_path,
            status,
            is_new: change == 0,
            is_deleted: change == 2,
            additions,
            deletions,
            is_binary,
            hunks: Vec::new(),
        })
    }

    fn hunk(&mut self) -> Option<DiffHunk> {
        let old_start = self.number()?;
        self.uint()?;
        let new_start = self.number()?;
        self.uint()?;
        Some(DiffHunk {
            header: None,
            old_start: Some(old_start),
            new_start: Some(new_start),
            lines: self.list(Self::line)?,
        })
    }

    fn line(&mut self) -> Option<DiffLine> {
        let kind = match self.byte()? & 0x7f {
            0 => "context",
            1 => "add",
            2 => "remove",
            3 => "header",
            _ => return None,
        };
        let content = self.text()?;
        // Skip highlight runs without allocating.
        let runs = usize::try_from(self.uint()?).ok()?;
        if runs > self.0.len() / 2 {
            return None;
        }
        for _ in 0..runs {
            self.byte()?;
            self.uint()?;
        }
        Some(DiffLine {
            kind: Cow::Borrowed(kind),
            content,
            old_line_number: None,
            new_line_number: None,
        })
    }
}

/// Frames as `encodeDiffFrame` writes them, for slot 7 and revision 300.
#[cfg(test)]
pub mod samples {
    fn bytes(hex: &str) -> Vec<u8> {
        let digits: Vec<_> = hex.chars().filter_map(|c| c.to_digit(16)).collect();
        digits.chunks(2).map(|pair| (pair[0] * 16 + pair[1]) as u8).collect()
    }

    /// `a.rs` modified, `new.rs` added, the binary `b.png` deleted and `old` renamed to `big`.
    pub fn begin() -> Vec<u8> {
        bytes(
            "400701ac0200026162026364000404612e7273000100010101066e65772e7273000000ac020001\
             05622e706e6700020100000003626967036f6c640300090901",
        )
    }

    /// Incremental revision 301 based on 300: `a.rs` unchanged (`body=0`), `new.rs` changed (`body=1`).
    pub fn incremental_begin() -> Vec<u8> {
        bytes(
            "400701ad02ac02026162026364000204612e7273000100010100066e65772e7273000000ad020001",
        )
    }

    /// The lines of `a.rs`, one of them with colours.
    pub fn bodies() -> Vec<u8> {
        bytes("410701ac020104612e727301c80102c901020403024040000002c3a900820178010101010000")
    }

    /// Leaves out `big`.
    pub fn end() -> Vec<u8> {
        bytes("420701ac020101036269670000")
    }

    pub fn failed() -> Vec<u8> {
        bytes("420701ac02000005026e6f")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read() -> DiffRead {
        let mut read = DiffRead::new("diff-1".into(), "/w".into(), DiffCompare::uncommitted(), false, 1);
        read.started(7, "sub".into());
        read
    }

    #[test]
    fn the_files_are_known_before_their_lines_and_bodies_stream_incrementally() {
        let mut read = read();
        let Some(DiffProgress::Listed { files, incremental }) = read.receive(&samples::begin()) else {
            panic!("expected Listed");
        };
        assert!(!incremental);
        let listed: Vec<_> = files
            .iter()
            .map(|f| (f.path.as_str(), f.old_path.as_deref(), f.is_new, f.is_deleted, f.additions, f.deletions))
            .collect();
        assert_eq!(
            listed,
            [
                ("a.rs", None, false, false, 1, 1),
                ("new.rs", None, true, false, 300, 0),
                ("b.png", None, false, true, 0, 0),
                ("big", Some("old"), false, false, 9, 9),
            ]
        );
        let loading: Vec<_> = files.iter().map(ParsedDiffFile::is_loading).collect();
        assert_eq!(loading, [true, true, false, true]);

        let Some(DiffProgress::Bodies(bodies)) = read.receive(&samples::bodies()) else {
            panic!("expected incremental Bodies");
        };
        assert_eq!(bodies.len(), 1);
        assert_eq!(bodies[0].0, "a.rs");
        let hunk = &bodies[0].1[0];
        assert_eq!((hunk.old_start, hunk.new_start), (Some(200), Some(201)));
        let lines: Vec<_> = hunk.lines.iter().map(|l| (l.kind.as_ref(), l.content.as_str())).collect();
        assert_eq!(lines, [("header", "@@"), ("context", "é"), ("remove", "x"), ("add", "")]);

        let Some(DiffProgress::Finished { omitted, error }) = read.receive(&samples::end()) else {
            panic!("expected Finished");
        };
        assert_eq!(omitted, vec!["big"]);
        assert_eq!(error, None);

        // Next revision builds on committed 300: unchanged a.rs is not loading, changed new.rs is.
        let Some(DiffProgress::Listed { files, incremental }) =
            read.receive(&samples::incremental_begin())
        else {
            panic!("expected incremental Listed");
        };
        assert!(incremental);
        assert_eq!(files.len(), 2);
        assert!(!files[0].is_loading(), "unchanged file reuses committed hunks");
        assert!(files[1].is_loading(), "changed file streams new body");
    }

    #[test]
    fn frames_of_something_else_are_ignored() {
        let mut early = DiffRead::new("diff-1".into(), "/w".into(), DiffCompare::uncommitted(), false, 1);
        assert!(early.receive(&samples::begin()).is_none());

        let mut read = read();
        let mut other_slot = samples::begin();
        other_slot[1] = 8;
        assert!(read.receive(&other_slot).is_none());
        assert!(read.receive(&[0x20, 7, 1, 0]).is_none());
        assert!(read.receive(&[]).is_none());

        // The daemon started over mid-revision.
        read.receive(&samples::begin());
        read.revision += 1;
        assert!(read.receive(&samples::bodies()).is_none());
        assert!(read.receive(&samples::end()).is_none());
    }

    #[test]
    fn a_broken_frame_ends_the_read_with_an_error() {
        for frame in [samples::begin(), samples::bodies(), samples::end(), samples::failed()] {
            for length in 3..frame.len() {
                let mut read = read();
                if frame[0] != BEGIN {
                    read.receive(&samples::begin());
                }
                let progress = read.receive(&frame[..length]);
                assert!(
                    matches!(progress, Some(DiffProgress::Finished { error: Some(_), .. })),
                    "{length} bytes of {:#x}: {progress:?}",
                    frame[0]
                );
            }
        }
        let mut newer = samples::begin();
        newer[2] = VERSION + 1;
        assert!(matches!(
            read().receive(&newer),
            Some(DiffProgress::Finished { error: Some(_), .. })
        ));
        // A count that no frame of this size can hold.
        let huge = [END, 7, VERSION, 0, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f];
        assert!(matches!(
            read().receive(&huge),
            Some(DiffProgress::Finished { error: Some(_), .. })
        ));
    }
}

#[cfg(test)]
#[test]
fn diff_prefetch_rejects_binary_minified_and_oversized_bodies() {
    let mut file = ParsedDiffFile {
        path: "src/prefetch.rs".into(),
        hunks: vec![DiffHunk {
            lines: vec![DiffLine {
                kind: "add".into(),
                content: "let n = 42;".into(),
                ..Default::default()
            }],
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(prefetchable_file(&file));
    file.is_binary = true;
    assert!(!prefetchable_file(&file));
    file.is_binary = false;
    file.hunks[0].lines[0].content =
        "x".repeat(crate::diff_highlight::MAX_WRAPPED_DIFF_LINE_BYTES + 1);
    assert!(!prefetchable_file(&file));
    let line = "x".repeat(1024);
    assert!(!prefetchable_diff_lines(std::iter::repeat_n(
        line.as_str(),
        PREFETCH_DIFF_BYTES / 1024 + 1
    )));
    assert!(!prefetchable_diff_lines(std::iter::repeat_n(
        "",
        PREFETCH_DIFF_LINES + 1
    )));
}
