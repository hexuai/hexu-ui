use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use std::io::Read;
use std::path::{Path, PathBuf};

const DIRECTORY: &str = ".paseo/board-attachments";
const MAX_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachmentKind {
    Image,
    Audio,
    Video,
    Document,
    File,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    id: String,
    pub name: String,
    pub size: u64,
}

impl Attachment {
    pub fn kind(&self) -> AttachmentKind {
        use AttachmentKind::*;
        match self
            .name
            .rsplit_once('.')
            .map(|(_, ext)| ext.to_ascii_lowercase())
            .as_deref()
        {
            Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg") => Image,
            Some("aac" | "flac" | "m4a" | "mp3" | "ogg" | "wav" | "opus") => Audio,
            Some("avi" | "mov" | "mp4" | "mkv" | "webm") => Video,
            Some("csv" | "doc" | "docx" | "md" | "pdf" | "txt" | "xlsx") => Document,
            _ => File,
        }
    }

    fn relative(&self) -> PathBuf {
        Path::new(DIRECTORY).join(&self.id).join(&self.name)
    }

    pub fn markdown(&self) -> String {
        let url = format!("{DIRECTORY}/{}/{}", self.id, encode(&self.name));
        let label = escape_label(&self.name);
        let prefix = if self.kind() == AttachmentKind::Image {
            "!"
        } else {
            ""
        };
        format!("{prefix}[{label}]({url} \"hexu-ui-attachment:{}\")", self.size)
    }

    fn parse(url: &str, title: &str) -> Option<Self> {
        let (id, name) = url
            .strip_prefix(DIRECTORY)?
            .strip_prefix('/')?
            .split_once('/')?;
        if id.len() != 64
            || !id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return None;
        }
        let name = percent_decode_str(name).decode_utf8().ok()?;
        let size = title.strip_prefix("hexu-ui-attachment:")?.parse().ok()?;
        (valid_name(&name) && size <= MAX_BYTES as u64).then(|| Self {
            id: id.to_owned(),
            name: name.into_owned(),
            size,
        })
    }

    pub fn resolve(&self, cwd: &str) -> Result<PathBuf, String> {
        let root = Path::new(cwd)
            .canonicalize()
            .map_err(|err| err.to_string())?;
        let path = root.join(self.relative());
        let real = path.canonicalize().map_err(|err| err.to_string())?;
        if real != path || !real.is_file() {
            return Err(
                "Attachment must be a regular file in this workspace's attachment folder.".into(),
            );
        }
        Ok(real)
    }

    pub fn stage_path(cwd: &str, path: &Path) -> Result<Self, String> {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("Invalid filename.")?;
        if !std::fs::metadata(path).is_ok_and(|meta| meta.is_file()) {
            return Err(format!("{name} is not a regular file."));
        }
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .and_then(|file| file.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes))
            .map_err(|err| format!("Could not read {name}: {err}"))?;
        Self::stage(cwd, name, &bytes)
    }

    pub fn stage(cwd: &str, name: &str, bytes: &[u8]) -> Result<Self, String> {
        use sha2::{Digest, Sha256};
        if !valid_name(name) {
            return Err("The filename cannot be stored as a board attachment.".into());
        }
        if bytes.len() > MAX_BYTES {
            return Err(format!("{name} exceeds the 32 MiB board attachment limit."));
        }
        let attachment = Self {
            id: Sha256::digest(bytes)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
            name: name.to_owned(),
            size: bytes.len() as u64,
        };
        if cfg!(test) {
            return Ok(attachment);
        }
        attachment
            .save(Path::new(cwd), bytes)
            .map_err(|err| format!("Could not store {name}: {err}"))?;
        Ok(attachment)
    }

    fn save(&self, cwd: &Path, bytes: &[u8]) -> std::io::Result<()> {
        let mut dir = cwd.canonicalize()?;
        for component in [".paseo", "board-attachments", &self.id] {
            dir.push(component);
            match std::fs::create_dir(&dir) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(err),
            }
            if !dir.symlink_metadata()?.file_type().is_dir() {
                return Err(std::io::Error::other(
                    "Attachment folder contains a symbolic link",
                ));
            }
        }
        crate::session::write_private(&dir, &self.name, bytes)
    }
}

fn valid_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    !name.is_empty()
        && name.len() <= 255
        && !name.ends_with(['.', ' '])
        && !name.contains(['/', '\\', ':', '<', '>', '|', '?', '*', '"'])
        && !name.chars().any(char::is_control)
        && !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        && !(stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit())
}

fn encode(value: &str) -> String {
    utf8_percent_encode(value, NON_ALPHANUMERIC).to_string()
}

fn escape_label(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch.is_ascii_punctuation() {
            escaped.push('\\');
        }
        escaped.push(if ch.is_control() { ' ' } else { ch });
    }
    escaped
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reference {
    Board {
        workspace: String,
        post: Option<u64>,
    },
    Conversation {
        agent: String,
        row: Option<u64>,
    },
}

impl Reference {
    pub fn parse(url: &str) -> Option<Self> {
        let mut parts = url.strip_prefix("paseo://")?.split('/');
        let route = parts.next()?;
        let raw_id = parts.next()?;
        if !raw_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.~%".contains(&b))
        {
            return None;
        }
        let id = percent_decode_str(raw_id).decode_utf8().ok()?;
        if id.is_empty()
            || id.len() > 256
            || matches!(&*id, "." | "..")
            || id.contains(['/', '\\', '?', '#', '%', ':'])
            || id.chars().any(char::is_control)
        {
            return None;
        }
        let number = match parts.next() {
            Some(number) => {
                let number = number.parse::<u64>().ok()?;
                Some(std::num::NonZeroU64::new(number)?.get())
            }
            None => None,
        };
        if parts.next().is_some() {
            return None;
        }
        let id = id.into_owned();
        match (route, number) {
            ("board", post) => Some(Self::Board {
                workspace: id,
                post,
            }),
            ("agent", None) => Some(Self::Conversation {
                agent: id,
                row: None,
            }),
            ("message", Some(row)) => Some(Self::Conversation {
                agent: id,
                row: Some(row),
            }),
            _ => None,
        }
    }

    pub fn markdown(&self, label: &str) -> String {
        let url = match self {
            Self::Board {
                workspace,
                post: None,
            } => format!("paseo://board/{}", encode(workspace)),
            Self::Board {
                workspace,
                post: Some(post),
            } => format!("paseo://board/{}/{post}", encode(workspace)),
            Self::Conversation { agent, row: None } => format!("paseo://agent/{}", encode(agent)),
            Self::Conversation {
                agent,
                row: Some(row),
            } => format!("paseo://message/{}/{row}", encode(agent)),
        };
        format!("[{}]({url})", escape_label(label))
    }
}

#[derive(Clone, Debug)]
pub enum Extra {
    Attachment(Attachment),
    InvalidAttachment,
    Reference { label: String, target: Reference },
}

pub fn split(text: &str) -> (String, Vec<Extra>) {
    use pulldown_cmark::{Event, Parser, Tag, TagEnd};
    let mut extras = Vec::new();
    let mut kept = String::new();
    let mut start = 0;
    let mut events = Parser::new(text).into_offset_iter();
    // Generated references occupy their own top-level paragraph. Markdown examples and
    // links embedded within a paragraph keep their original formatting.
    let mut nesting = 0usize;
    while let Some((event, span)) = events.next() {
        match event {
            Event::Start(Tag::Paragraph) if nesting == 0 => {
                let mut items = Vec::new();
                for (item, _) in events.by_ref() {
                    if item == Event::End(TagEnd::Paragraph) {
                        break;
                    }
                    items.push(item);
                }
                let [Event::Start(tag), label @ .., Event::End(end)] = items.as_slice() else {
                    continue;
                };
                if !label.iter().all(|event| matches!(event, Event::Text(_))) {
                    continue;
                }
                let (url, title, is_link) = match (tag, end) {
                    (
                        Tag::Link {
                            dest_url, title, ..
                        },
                        TagEnd::Link,
                    ) => (dest_url, title, true),
                    (
                        Tag::Image {
                            dest_url, title, ..
                        },
                        TagEnd::Image,
                    ) => (dest_url, title, false),
                    _ => continue,
                };
                let extra = if title.starts_with("hexu-ui-attachment:") {
                    Some(
                        Attachment::parse(url, title)
                            .map_or(Extra::InvalidAttachment, Extra::Attachment),
                    )
                } else if is_link {
                    Reference::parse(url).map(|target| {
                        let label = label
                            .iter()
                            .filter_map(|item| match item {
                                Event::Text(text) => Some(text.as_ref()),
                                _ => None,
                            })
                            .collect();
                        Extra::Reference { label, target }
                    })
                } else {
                    None
                };
                if let Some(extra) = extra {
                    kept.push_str(&text[start..span.start]);
                    start = span.end;
                    extras.push(extra);
                }
            }
            Event::Start(_) => nesting += 1,
            Event::End(_) => nesting = nesting.saturating_sub(1),
            _ => {}
        }
    }
    kept.push_str(&text[start..]);
    (kept, extras)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::append_markdown;

    #[test]
    fn board_attachments_round_trip_unicode_and_markdown_punctuation() {
        let mut post = "@tests See below.".to_owned();
        let image = Attachment::stage("/unused", "résumé [final] #2.png", b"pixels").unwrap();
        let file = Attachment::stage("/unused", "work_(1).zip", b"file data").unwrap();
        append_markdown(&mut post, &image.markdown());
        append_markdown(&mut post, &file.markdown());
        let (body, blocks) = split(&post);
        assert_eq!(body.trim(), "@tests See below.");
        let [Extra::Attachment(first), Extra::Attachment(second)] = blocks.as_slice() else {
            panic!("{blocks:?}");
        };
        assert_eq!(first, &image);
        assert_eq!(second, &file);
        assert_eq!(first.size, 6);
    }

    #[test]
    fn board_attachment_kind_uses_case_insensitive_suffix() {
        for (name, kind) in [
            ("clip.WEBM", AttachmentKind::Video),
            ("cover.JPG", AttachmentKind::Image),
            ("track.m4a", AttachmentKind::Audio),
            ("report.pdf", AttachmentKind::Document),
            ("archive.png.zip", AttachmentKind::File),
            ("README", AttachmentKind::File),
        ] {
            assert_eq!(
                Attachment::stage("/unused", name, b"").unwrap().kind(),
                kind
            );
        }
    }

    #[test]
    fn board_attachment_rejects_unsafe_paths_and_metadata() {
        let id = "a".repeat(64);
        for raw in [
            "..", "%2e%2e", "a%2Fb", "a%5Cb", "a%00b", "C%3Afile", "CON.txt", "",
        ] {
            assert_eq!(
                Attachment::parse(&format!("{DIRECTORY}/{id}/{raw}"), "hexu-ui-attachment:0"),
                None,
                "{raw}"
            );
        }
        for url in [
            format!("/{DIRECTORY}/{id}/doc.txt"),
            format!("https://example.com/{DIRECTORY}/{id}/doc.txt"),
            format!("{DIRECTORY}/../doc.txt"),
            "file:///etc/passwd".into(),
            "javascript:alert(1)".into(),
        ] {
            assert_eq!(Attachment::parse(&url, "hexu-ui-attachment:0"), None, "{url}");
        }
        let (_, extras) = split("![bad](file:///etc/passwd \"hexu-ui-attachment:0\")");
        assert!(matches!(extras.as_slice(), [Extra::InvalidAttachment]));
        let url = format!("{DIRECTORY}/{id}/doc.txt");
        for title in [
            "",
            "hexu-ui-attachment:-1",
            "hexu-ui-attachment:33554433",
            "hexu-ui-attachment:abc",
        ] {
            assert_eq!(Attachment::parse(&url, title), None, "{title}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn board_attachment_storage_rejects_symlink_escape_and_writes_private_files() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let root = std::env::temp_dir().join(format!("hexu-ui-board-storage-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let file = Attachment::stage("/unused", "image.png", b"test").unwrap();
        let folder = root.join(".paseo");
        let external = root.join("external");
        std::fs::create_dir(&external).unwrap();
        symlink(&external, &folder).unwrap();
        assert!(file.save(&root, b"test").is_err());
        assert!(std::fs::read_dir(&external).unwrap().next().is_none());

        std::fs::remove_file(&folder).unwrap();
        file.save(&root, b"test").unwrap();
        let local = file.resolve(root.to_str().unwrap()).unwrap();
        assert_eq!(std::fs::read(&local).unwrap(), b"test");
        assert_eq!(
            std::fs::metadata(&local).unwrap().permissions().mode() & 0o777,
            0o600
        );
        std::fs::remove_file(&local).unwrap();
        symlink("/etc/passwd", &local).unwrap();
        assert!(file.resolve(root.to_str().unwrap()).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn board_references_round_trip_and_keep_labels() {
        for target in [
            Reference::Board {
                workspace: "sibling-worktree".into(),
                post: None,
            },
            Reference::Board {
                workspace: "sibling-worktree".into(),
                post: Some(42),
            },
            Reference::Conversation {
                agent: "agent id".into(),
                row: None,
            },
            Reference::Conversation {
                agent: "agent-id".into(),
                row: Some(u64::MAX),
            },
        ] {
            let (text, extras) = split(&target.markdown("Jump to [target]"));
            assert!(text.is_empty());
            let [
                Extra::Reference {
                    label,
                    target: found,
                },
            ] = extras.as_slice()
            else {
                panic!("{extras:?}");
            };
            assert_eq!(found, &target);
            assert_eq!(label, "Jump to [target]");
        }
    }

    #[test]
    fn board_reference_rejects_unknown_routes_and_invalid_ids() {
        for url in [
            "https://angel.local/agent/example",
            "paseo://host/test",
            "paseo://board//42",
            "paseo://board/../42",
            "paseo://board/%2Fhidden/42",
            "paseo://board/ws/0",
            "paseo://agent/test?host=other",
            "paseo://agent/test/1",
            "paseo://message/test",
            "paseo://message/test/1/2",
            "paseo://message/test/18446744073709551616",
        ] {
            assert_eq!(Reference::parse(url), None, "{url}");
        }
    }

    #[test]
    fn board_plain_and_markdown_posts_keep_their_content() {
        for original in [
            "Just a message.",
            "**bold** and `code`\n\n[Official docs](https://paseo.sh)",
            "![ordinary image](images/preview.png)",
            "```md\n[Code example](paseo://board/workspace/1)\n```",
            "> [Quoted link](paseo://board/workspace/1)",
            "See [the board](paseo://board/workspace/1) today.",
        ] {
            let (kept, blocks) = split(original);
            assert_eq!(kept, original);
            assert!(blocks.is_empty());
        }
    }
}
