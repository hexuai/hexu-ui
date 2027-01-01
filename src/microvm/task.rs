use super::*;
use serde_json::{Value, json};
use std::collections::VecDeque;
#[cfg(not(target_arch = "wasm32"))]
use std::process::Stdio;
use std::sync::Mutex;
#[cfg(not(target_arch = "wasm32"))]
use tokio::io::{AsyncRead, AsyncReadExt};
#[cfg(not(target_arch = "wasm32"))]
use tokio::process::Command;
#[cfg(not(target_arch = "wasm32"))]
use tokio::sync::watch;

const MAX_TASKS: usize = 32;
const TAIL_BYTES: usize = 8192;
const LINE_BYTES: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Starting,
    Running,
    Cancelling,
    Cancelled,
    Succeeded,
    Failed,
}

impl Status {
    fn active(self) -> bool {
        matches!(self, Self::Starting | Self::Running | Self::Cancelling)
    }
}

struct Progress {
    status: Status,
    exit_code: Option<i32>,
    error: Option<String>,
    output: Tail,
}

pub(super) struct Reporter(Arc<Mutex<Progress>>);

impl Reporter {
    pub(super) fn starting(&self) {
        let mut progress = self.0.lock().unwrap();
        if progress.status == Status::Starting {
            progress.status = Status::Running;
        }
    }

    fn append(&self, line: String, omitted: bool) {
        let mut progress = self.0.lock().unwrap();
        progress.output.truncated |= omitted;
        progress.output.push(line);
    }
}

struct Task {
    id: String,
    workspace: String,
    persistent: bool,
    progress: Arc<Mutex<Progress>>,
    #[cfg(not(target_arch = "wasm32"))]
    cancel: watch::Sender<bool>,
}

#[derive(Default)]
pub(crate) struct Tasks(VecDeque<Task>);

impl Tasks {
    pub(crate) fn active_one_shot(&self) -> Option<String> {
        self.0
            .iter()
            .find(|task| !task.persistent && task.progress.lock().unwrap().status.active())
            .map(|task| task.id.clone())
    }

    pub(crate) fn active(&self) -> bool {
        self.0
            .iter()
            .any(|task| task.progress.lock().unwrap().status.active())
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn start(
        &mut self,
        _ctx: egui::Context,
        _workspace: String,
        _folder: String,
        _cfg: Settings,
        _prompt: String,
    ) -> Result<Value, &'static str> {
        Err("MicroVM tasks are unavailable in the browser.")
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn start(
        &mut self,
        ctx: egui::Context,
        workspace: String,
        folder: String,
        cfg: Settings,
        prompt: String,
    ) -> Result<Value, &'static str> {
        if cfg!(test) {
            return Err("MicroVM task launch is disabled in tests.");
        }
        let argv = run::harness(&cfg, prompt)?;
        let id = crate::browser::new_uuid_v4();
        self.spawn(
            ctx,
            id.clone(),
            workspace,
            cfg.persistent,
            move |executor, reporter, cancel| {
                let rt = probe::local(&executor)?;
                let root = crate::session::state_dir()
                    .ok_or("No private state directory.")?
                    .join("microvm");
                executor.block_on(smol::manager_task(
                    &root, &rt, &cfg, &folder, &id, &argv, reporter, cancel,
                ))
            },
        )
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn spawn(
        &mut self,
        ctx: egui::Context,
        id: String,
        workspace: String,
        persistent: bool,
        operation: impl FnOnce(
            tokio::runtime::Runtime,
            &Reporter,
            watch::Receiver<bool>,
        ) -> Result<Option<i32>, String>
        + Send
        + 'static,
    ) -> Result<Value, &'static str> {
        if self.active() {
            return Err("A Manager MicroVM task is already active.");
        }
        let progress = Arc::new(Mutex::new(Progress {
            status: Status::Starting,
            exit_code: None,
            error: None,
            output: Tail::default(),
        }));
        let reporter = Reporter(progress.clone());
        let (cancel, receiver) = watch::channel(false);
        let task = Task {
            id,
            workspace,
            persistent,
            progress,
            cancel,
        };
        std::thread::Builder::new()
            .name("hexu-ui-microvm-task".into())
            .spawn(move || {
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| "Could not start the MicroVM task executor.".to_owned())
                    .and_then(|executor| operation(executor, &reporter, receiver));
                let mut progress = reporter.0.lock().unwrap();
                progress.status = match result {
                    Ok(None) => Status::Cancelled,
                    Ok(Some(0)) => Status::Succeeded,
                    Ok(Some(_)) | Err(_) => Status::Failed,
                };
                match result {
                    Ok(code) => progress.exit_code = code,
                    Err(message) => progress.error = Some(message),
                }
                drop(progress);
                crate::pane::wake_panes(
                    &ctx,
                    &[crate::pane::Pane::Composer, crate::pane::Pane::Page],
                );
            })
            .map_err(|_| "Could not start the MicroVM task worker.")?;
        let reply = task.summary(&task.progress.lock().unwrap());
        if self.0.len() == MAX_TASKS {
            self.0.pop_front();
        }
        self.0.push_back(task);
        Ok(reply)
    }

    pub(crate) fn query(
        &self,
        id: &str,
        output: bool,
        cancel: bool,
        preview: bool,
    ) -> Result<Value, &'static str> {
        let task = self
            .0
            .iter()
            .find(|task| task.id == id)
            .ok_or("Unknown MicroVM task in this hexu window.")?;
        let mut progress = task.progress.lock().unwrap();
        if cancel && !preview && progress.status.active() {
            progress.status = Status::Cancelling;
            #[cfg(not(target_arch = "wasm32"))]
            let _ = task.cancel.send(true);
        }
        let mut reply = task.summary(&progress);
        if output {
            reply["untrusted"] = json!(true);
            reply["output"] = json!(progress.output.text());
            reply["truncated"] = json!(progress.output.truncated);
        }
        Ok(reply)
    }
}

impl Task {
    fn summary(&self, progress: &Progress) -> Value {
        json!({
            "taskId": self.id, "workspaceId": self.workspace, "persistent": self.persistent,
            "status": progress.status, "exitCode": progress.exit_code, "error": progress.error,
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) async fn execute(
    mut command: Command,
    reporter: &Reporter,
    mut cancel: watch::Receiver<bool>,
) -> Result<Option<i32>, String> {
    if *cancel.borrow() || cancel.has_changed().is_err() {
        return Ok(None);
    }
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "Could not start the smolvm task command.")?;
    reporter.starting();
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    tokio::select! {
        biased;
        _ = cancel.changed() => {
            child.kill().await.map_err(|_| "Could not stop the smolvm task command.")?;
            Ok(None)
        }
        result = tokio::time::timeout(run::JOB + std::time::Duration::from_secs(10), async {
            tokio::try_join!(child.wait(), drain(stdout, reporter), drain(stderr, reporter))
        }) => {
            let (status, (), ()) = result.map_err(|_| "The smolvm task command timed out.")?
                .map_err(|_| "Could not collect smolvm task output.")?;
            status.code().map(Some).ok_or_else(|| "The smolvm task command was interrupted.".into())
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
async fn drain(mut pipe: impl AsyncRead + Unpin, reporter: &Reporter) -> std::io::Result<()> {
    let mut scrubber = Scrubber::default();
    let mut chunk = [0; 4096];
    loop {
        let n = pipe.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        for &byte in &chunk[..n] {
            if let Some((line, omitted)) = scrubber.feed(byte) {
                reporter.append(line, omitted);
            }
        }
    }
    if !scrubber.line.is_empty() || scrubber.oversized {
        let (line, omitted) = scrubber.finish(false);
        reporter.append(line, omitted);
    }
    Ok(())
}

#[derive(Default)]
struct Tail {
    lines: VecDeque<String>,
    bytes: usize,
    truncated: bool,
}

impl Tail {
    fn push(&mut self, line: String) {
        self.bytes += line.len();
        self.lines.push_back(line);
        while self.bytes > TAIL_BYTES {
            self.bytes -= self.lines.pop_front().unwrap().len();
            self.truncated = true;
        }
    }

    fn text(&self) -> String {
        self.lines.iter().map(String::as_str).collect()
    }
}

#[derive(Default)]
enum Escape {
    #[default]
    Text,
    Start,
    Intermediate,
    Csi,
    String,
    StringEnd,
}

#[derive(Default)]
struct Scrubber {
    line: Vec<u8>,
    escape: Escape,
    oversized: bool,
    pem: bool,
    pending_c2: bool,
}

impl Scrubber {
    fn feed(&mut self, b: u8) -> Option<(String, bool)> {
        use Escape::*;
        // C1 controls may arrive as UTF-8, including a split across pipe reads.
        if std::mem::take(&mut self.pending_c2) {
            if (0x80..=0x9f).contains(&b) {
                self.escape = match b {
                    0x9b => Csi,
                    0x90 | 0x98 | 0x9d | 0x9e | 0x9f => String,
                    0x9c => Text,
                    _ => std::mem::take(&mut self.escape),
                };
                return None;
            }
            if matches!(self.escape, Text) {
                self.push_byte(0xc2);
            }
        }
        if b == 0xc2 {
            self.pending_c2 = true;
            return None;
        }
        self.escape = match self.escape {
            Text if b == 0x1b => Start,
            Text if b == b'\n' => return Some(self.finish(true)),
            Text => {
                // Drop ASCII controls here, before detecting split credential markers.
                if b == b'\t' {
                    self.push_byte(b' ');
                } else if b >= 0x20 && b != 0x7f {
                    self.push_byte(b);
                }
                Text
            }
            Start if b == b'[' => Csi,
            Start if matches!(b, b']' | b'P' | b'X' | b'^' | b'_') => String,
            Start | Intermediate if (0x20..=0x2f).contains(&b) => Intermediate,
            Start | Intermediate => Text,
            Csi if (0x40..=0x7e).contains(&b) => Text,
            Csi => Csi,
            String if b == 7 => Text,
            String if b == 0x1b => StringEnd,
            StringEnd if b == b'\\' || b == 7 => Text,
            String | StringEnd => String,
        };
        None
    }

    fn push_byte(&mut self, byte: u8) {
        if self.line.len() < LINE_BYTES {
            self.line.push(byte);
        } else {
            self.oversized = true;
        }
    }

    fn finish(&mut self, newline: bool) -> (String, bool) {
        let text: String = String::from_utf8_lossy(&self.line).chars().filter(|&ch| {
            !ch.is_control() && !matches!(ch, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        }).collect();
        self.line.clear();
        let oversized = std::mem::take(&mut self.oversized);
        let lower = text.to_ascii_lowercase();
        let end_pem = lower.rfind("-----end ");
        let begin_pem = lower.rfind("-----begin ");
        let redact =
            self.pem || begin_pem.is_some() || end_pem.is_some() || looks_sensitive(&lower);
        self.pem = begin_pem > end_pem || (self.pem && end_pem.is_none());
        let mut text = if oversized {
            "[Long line omitted]".into()
        } else if redact {
            "[Redacted]".into()
        } else {
            text
        };
        if newline {
            text.push('\n');
        }
        (text, oversized)
    }
}

fn looks_sensitive(line: &str) -> bool {
    const MARKERS: &[&str] = &[
        "authorization",
        "bearer ",
        "basic ",
        "password",
        "passwd",
        "passphrase",
        "credential",
        "secret",
        "token",
        "api_key",
        "api-key",
        "apikey",
        "api key",
        "access_key",
        "access-key",
        "private_key",
        "private-key",
        "cookie",
        "client_assertion",
        "-----begin",
        "-----end",
        "github_pat_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "sk-",
        "xox",
        "aiza",
        "ya29.",
        "glpat-",
        "hf_",
        "npm_",
    ];
    // Match recognizable unlabeled credentials and URIs with embedded userinfo.
    MARKERS.iter().any(|marker| line.contains(marker))
        || line.split_whitespace().any(|word| {
            (word.contains("eyj") && word.matches('.').count() >= 2)
                || word.as_bytes().windows(20).any(|candidate| {
                    matches!(&candidate[..4], b"akia" | b"asia")
                        && candidate[4..].iter().all(u8::is_ascii_alphanumeric)
                })
                || word.split_once("://").is_some_and(|(_, rest)| {
                    rest.split('/').next().is_some_and(|s| s.contains('@'))
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scrub(input: &[u8], tail: &mut Tail) {
        let mut scrubber = Scrubber::default();
        for &byte in input {
            if let Some((line, omitted)) = scrubber.feed(byte) {
                tail.truncated |= omitted;
                tail.push(line);
            }
        }
        if !scrubber.line.is_empty() || scrubber.oversized {
            let (line, omitted) = scrubber.finish(false);
            tail.truncated |= omitted;
            tail.push(line);
        }
    }

    #[test]
    fn task_output_strips_terminal_sequences_and_redacts_credentials() {
        let mut tail = Tail::default();
        scrub(
            b"hello \x1b[31mworld\x1b[0m\n\x1b]52;c;clipboard-secret\x07\xc2\x9d0;hidden\xc2\x9cdone\nAuth\x1b[31morization: Bearer synthetic\nOPENAI_API_KEY=synthetic-key\npassword=synthetic-password\nghp_example\n-----BEGIN PRIVATE KEY-----\nbody-of-pem\n-----END PRIVATE KEY-----\n",
            &mut tail,
        );
        assert_eq!(
            tail.text(),
            "hello world\ndone\n[Redacted]\n[Redacted]\n[Redacted]\n[Redacted]\n[Redacted]\n[Redacted]\n[Redacted]\n"
        );
        assert!(!tail.truncated);
    }

    #[test]
    fn task_output_retains_complete_bounded_lines_and_omits_oversized_lines() {
        let mut tail = Tail::default();
        scrub(b"earliest\n", &mut tail);
        for _ in 0..50 {
            scrub(format!("{}\n", "世界".repeat(300)).as_bytes(), &mut tail);
        }
        scrub(
            format!("token={}unlabelled-fragment\nend", "a".repeat(LINE_BYTES)).as_bytes(),
            &mut tail,
        );
        let output = tail.text();
        assert!(tail.truncated);
        assert!(output.len() <= TAIL_BYTES);
        assert!(output.starts_with("世界"));
        assert!(output.ends_with("[Long line omitted]\nend"));
        assert!(!output.contains("earliest"));
        assert!(!output.contains("unlabelled-fragment"));
    }
}
