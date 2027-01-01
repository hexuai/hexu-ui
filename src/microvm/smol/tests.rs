use super::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;

const FAKE: &str = r#"#!/bin/sh
set -eu
cd "$(dirname "$0")"
test "$1" = machine
echo "$2" >> calls
if test "$2" = create; then find store -name machine.json -exec cp -p {} intent-at-create \;; fi
if test -f fail && test "$(cat fail)" = "$2"; then echo failed >&2; exit 1; fi
if test "$2" = ls; then
    test "$3" = --json
    if test -f override; then cat override; exit; fi
    if ! test -f state; then echo '[]'; exit; fi
    image=guest
    if test -f inventory-image; then image=$(cat inventory-image); fi
    printf '[{"name":"%s","state":"%s","branchable":%s,"labels":{"hexu-ui":"%s"},"image":"%s",%s,"shared_folders":[{"host":"%s","guest":"/workspace","mode":"%s"}],"network":%s}]\n' \
        "$(cat name)" "$(cat state)" "$(cat branchable)" "$(cat owner)" "$image" "$(cat limits)" "$PWD/my repo" "$(cat mode)" "$(cat network)"
    exit
fi
test "$3" = --name
if test "$2" = create; then
    test ! -e state
    if test -f interrupt-create; then kill -TERM "$$"; fi
    echo "$4" > name
    test "$5" = --label
    echo "${6#hexu-ui=}" > owner
    shift 6
    test "$1 $2 $3 $4 $5" = "--image guest --workdir /workspace --volume"
    case "$6" in
        "$PWD/my repo:/workspace:ro") echo ro > mode ;;
        "$PWD/my repo:/workspace") echo rw > mode ;;
        *) exit 2 ;;
    esac
    shift 6
    test "$1 $3 $5" = "--cpus --mem --storage"
    printf '"cpus":%s,"memory_mib":%s,"storage_gb":%s' "$2" "$4" "$6" > limits
    shift 6
    case "$*" in
        ""|"-- /bin/sleep infinity") echo false > network ;;
        "--net --block-private") echo 'true,"block_private":[]' > network ;;
        *) exit 3 ;;
    esac
    echo false > branchable
    echo created > state
    if test -f fail-after-create; then echo failed >&2; exit 1; fi
    exit
fi
test "$4" = "$(cat name)"
case "$2" in
    start)
        if test "$#" = 5; then test "$5" = --branchable; echo true > branchable; fi
        echo running > state ;;
    exec)
        test "$(cat state)" = running
        shift 4
        if test "$1" = --stream; then
            test "$2 $3" = "--timeout 30m"; shift 3;
            if test -f wait-task; then printf "running\n"; exec sleep 90; fi
        fi
        test "$#" = 7
        test "$1 $2 $3 $4 $5 $6" = "--workdir /workspace -- opencode run --"
        printf '%s' "$7" ;;
    pause) test "$(cat branchable)" = true; echo paused > state ;;
    resume) test "$(cat state)" = paused; echo running > state ;;
    stop) test "$(cat state)" = running; echo stopped > state ;;
    rm) test "$5" = --force; rm state ;;
    data-dir) printf "%s\n" "$PWD/disk" ;;
    *) exit 4 ;;
esac
"#;

struct Fixture {
    root: PathBuf,
    rt: Runtime,
    cfg: Settings,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(crate::browser::new_uuid_v4());
        fs::create_dir_all(root.join("my repo")).unwrap();
        let program = root.join("smolvm");
        fs::write(&program, FAKE).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        Self {
            root,
            rt: Runtime {
                program,
                smol: Support {
                    allow: true,
                    sessions: true,
                    ram: true,
                },
            },
            cfg: Settings {
                enabled: true,
                image: "guest".into(),
                offline: true,
                ..Settings::default()
            },
        }
    }

    async fn call(&self, expected: Option<&str>, action: Action) -> Result<Session, String> {
        operate(
            &self.root.join("store"),
            &self.rt,
            &self.cfg,
            self.root.join("my repo").to_str().unwrap(),
            expected,
            action,
        )
        .await
    }

    async fn create(&self) -> String {
        let machine = self.call(None, Action::Create).await.unwrap().machine.unwrap();
        assert_eq!(machine.status, Status::Running);
        machine.name().to_owned()
    }

    fn record(&self) -> PathBuf {
        fs::read_dir(self.root.join("store"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path()
            .join("machine.json")
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.root.join("calls"))
            .unwrap()
            .lines()
            .filter(|line| *line != "ls")
            .map(str::to_owned)
            .collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

#[tokio::test]
async fn create_publishes_private_intent_then_promotes_it() {
    let f = Fixture::new();
    let name = f.create().await;
    let path = f.root.join("intent-at-create");
    let intent: Record = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(intent.phase, Phase::Creating);
    assert_eq!(intent.name, name);
    assert_eq!(intent.owner, fs::read_to_string(f.root.join("owner")).unwrap().trim());
    assert_eq!(Path::new(&intent.folder), f.root.join("my repo"));
    assert_eq!(intent.image, f.cfg.image);
    assert_eq!(intent.writable, f.cfg.writable);
    assert_eq!(intent.offline, f.cfg.offline);
    assert_eq!(intent.limits, Some(f.cfg.limits));
    let live: Record = serde_json::from_slice(&fs::read(f.record()).unwrap()).unwrap();
    assert_eq!(live.phase, Phase::Live);
    assert_eq!(live.name, intent.name);
    assert_eq!(live.owner, intent.owner);
}

#[tokio::test]
async fn refresh_adopts_matching_machine_after_interrupted_create() {
    let f = Fixture::new();
    let fail = f.root.join("fail");
    fs::write(&fail, "ls").unwrap();
    assert!(f.call(None, Action::Create).await.is_err());
    let path = f.record();
    let saved = fs::read(&path).unwrap();
    let intent: Record = serde_json::from_slice(&saved).unwrap();
    assert_eq!(intent.phase, Phase::Creating);
    fs::remove_file(fail).unwrap();

    fs::write(f.root.join("owner"), "someone-else").unwrap();
    assert!(f.call(None, Action::Refresh).await.is_err());
    fs::write(f.root.join("owner"), &intent.owner).unwrap();
    fs::write(f.root.join("mode"), "rw").unwrap();
    assert!(f.call(None, Action::Refresh).await.is_err());
    assert_eq!(fs::read(&path).unwrap(), saved);
    fs::write(f.root.join("mode"), "ro").unwrap();
    fs::write(f.root.join("inventory-image"), "local:resolved").unwrap();

    let adopted = f.call(None, Action::Refresh).await.unwrap().machine.unwrap();
    assert_eq!(adopted.name(), intent.name);
    assert_eq!(adopted.status, Status::Stopped);
    let live: Record = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(live.phase, Phase::Live);
    assert_eq!(f.calls(), ["create"]);
}

#[tokio::test]
async fn refresh_clears_interrupted_intent_when_machine_is_absent() {
    let f = Fixture::new();
    fs::write(f.root.join("interrupt-create"), "").unwrap();
    assert!(f.call(None, Action::Create).await.is_err());
    let path = f.record();
    let intent: Record = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(intent.phase, Phase::Creating);

    assert!(f.call(None, Action::Refresh).await.unwrap().machine.is_none());
    assert!(!path.exists());
    assert_eq!(f.calls(), ["create"]);
}

#[tokio::test]
async fn failed_create_clears_intent_and_removes_owned_partial_machine() {
    for partial in [false, true] {
        let f = Fixture::new();
        if partial {
            fs::write(f.root.join("fail-after-create"), "").unwrap();
        } else {
            fs::write(f.root.join("fail"), "create").unwrap();
        }
        let err = f.call(None, Action::Create).await.unwrap_err();
        assert!(err.contains("failed"), "{err}");
        assert!(!f.record().exists());
        assert!(!f.root.join("state").exists());
        let calls = f.calls();
        assert_eq!(calls, if partial { &["create", "rm"][..] } else { &["create"][..] });
    }
}

#[tokio::test]
async fn prompts_share_a_machine_and_resume_saved_ram_after_reload() {
    let f = Fixture::new();
    let name = f.create().await;
    let id = Some(name.as_str());
    let record = f.record();
    assert_eq!(fs::metadata(&record).unwrap().permissions().mode() & 0o777, 0o600);
    let prompt = "first $(touch x)\n--net";
    let result = f.call(id, Action::Run(prompt.into())).await.unwrap();
    assert_eq!(result.output.as_deref(), Some(prompt));
    assert!(!fs::read_to_string(&record).unwrap().contains("first"));
    f.call(id, Action::Suspend).await.unwrap();
    let restored = f.call(None, Action::Refresh).await.unwrap().machine.unwrap();
    assert_eq!(restored.name(), name);
    assert_eq!(restored.status, Status::Suspended);
    assert!(f.call(id, Action::Run("blocked".into())).await.is_err());
    assert!(f.call(id, Action::Start).await.is_err());
    f.call(id, Action::Resume).await.unwrap();
    f.call(id, Action::Run("second".into())).await.unwrap();
    assert!(f.call(id, Action::Destroy).await.unwrap().machine.is_none());
    assert!(!record.exists());
    assert_eq!(
        f.calls(),
        ["create", "start", "exec", "pause", "resume", "exec", "stop", "rm"]
    );
}

#[tokio::test]
async fn missing_or_replaced_machine_never_inherits_an_action() {
    let f = Fixture::new();
    let name = f.create().await;
    let stale = Some(name.as_str());
    fs::write(f.root.join("override"), "bad inventory").unwrap();
    assert!(f.call(None, Action::Refresh).await.is_err());
    assert!(f.record().exists());
    fs::remove_file(f.root.join("override")).unwrap();
    fs::remove_file(f.root.join("state")).unwrap();
    assert!(f.call(stale, Action::Run("lost".into())).await.is_err());
    assert!(f.call(None, Action::Refresh).await.unwrap().machine.is_none());
    let new = f.create().await;
    assert!(f.call(stale, Action::Destroy).await.is_err());
    fs::write(f.root.join("owner"), "someone-else").unwrap();
    assert!(f.call(Some(&new), Action::Destroy).await.is_err());
    assert_eq!(f.calls(), ["create", "start", "create", "start"]);
}

#[tokio::test]
async fn access_network_image_and_runtime_are_checked_on_reuse() {
    let mut f = Fixture::new();
    f.cfg.offline = false;
    f.cfg.writable = true;
    let name = f.create().await;
    let id = Some(name.as_str());
    let cfg = f.cfg.clone();
    for changed in [
        Settings {
            offline: true,
            ..cfg.clone()
        },
        Settings {
            writable: false,
            ..cfg.clone()
        },
        Settings {
            image: "other".into(),
            ..cfg.clone()
        },
        Settings {
            enabled: false,
            ..cfg.clone()
        },
    ] {
        f.cfg = changed;
        assert!(f.call(id, Action::Run("blocked".into())).await.is_err());
    }
    f.cfg = cfg;
    fs::write(f.root.join("network"), "true").unwrap();
    assert!(f.call(id, Action::Run("private".into())).await.is_err());
    fs::write(f.root.join("network"), r#"true,"block_private":[]"#).unwrap();
    fs::write(f.root.join("mode"), "ro").unwrap();
    assert!(f.call(id, Action::Run("changed".into())).await.is_err());
    assert_eq!(f.calls(), ["create", "start"]);
}

#[tokio::test]
async fn unsupported_pause_is_disabled_and_stopped_machine_needs_start() {
    let mut f = Fixture::new();
    f.rt.smol.ram = false;
    let name = f.create().await;
    let id = Some(name.as_str());
    assert!(f.call(id, Action::Suspend).await.is_err());
    fs::write(f.root.join("state"), "stopped").unwrap();
    assert!(f.call(id, Action::Run("blocked".into())).await.is_err());
    assert!(f.call(id, Action::Resume).await.is_err());
    f.call(id, Action::Start).await.unwrap();
    fs::write(f.root.join("fail"), "exec").unwrap();
    assert!(f.call(id, Action::Run("once".into())).await.is_err());
    assert_eq!(f.calls(), ["create", "start", "start", "exec"]);
}

#[tokio::test]
async fn failed_resume_preserves_paused_machine_until_explicit_removal() {
    let f = Fixture::new();
    let name = f.create().await;
    let id = Some(name.as_str());
    f.call(id, Action::Suspend).await.unwrap();
    fs::write(f.root.join("fail"), "resume").unwrap();
    assert!(f.call(id, Action::Resume).await.is_err());
    let machine = f.call(None, Action::Refresh).await.unwrap().machine.unwrap();
    assert_eq!(machine.status, Status::Suspended);
    f.call(id, Action::Destroy).await.unwrap();
    assert_eq!(f.calls(), ["create", "start", "pause", "resume", "rm"]);
}

#[tokio::test]
async fn unsupported_inventory_or_newer_metadata_cannot_create_or_replace_a_machine() {
    let mut f = Fixture::new();
    f.rt.smol.sessions = false;
    assert!(f.call(None, Action::Create).await.is_err());
    assert!(!f.root.join("store").exists());
    f.rt.smol.sessions = true;
    f.create().await;
    let path = f.record();
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["version"] = 1.into();
    record.as_object_mut().unwrap().remove("phase");
    record.as_object_mut().unwrap().remove("limits");
    fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
    assert!(f.call(None, Action::Refresh).await.unwrap().machine.is_some());
    record["version"] = 3.into();
    let future = serde_json::to_vec(&record).unwrap();
    fs::write(&path, &future).unwrap();
    assert!(f.call(None, Action::Create).await.is_err());
    assert_eq!(fs::read(path).unwrap(), future);
    assert_eq!(f.calls(), ["create", "start"]);
}

#[tokio::test]
async fn failed_start_leaves_a_stopped_machine_and_failed_removal_keeps_its_record() {
    let f = Fixture::new();
    fs::write(f.root.join("fail"), "start").unwrap();
    assert!(f.call(None, Action::Create).await.is_err());
    let saved = f.call(None, Action::Refresh).await.unwrap().machine.unwrap();
    assert_eq!(saved.status, Status::Stopped);
    fs::write(f.root.join("fail"), "rm").unwrap();
    f.call(Some(saved.name()), Action::Start).await.unwrap();
    assert!(f.call(Some(saved.name()), Action::Destroy).await.is_err());
    assert!(f.record().exists());
    assert_eq!(f.calls(), ["create", "start", "start", "stop", "rm"]);
}

#[tokio::test]
async fn changing_defaults_does_not_resize_or_replace_existing_machine() {
    let mut f = Fixture::new();
    let custom = Limits {
        cpus: 4,
        memory_mib: 4096,
        disk_gib: 25,
    };
    f.cfg.limits = custom;
    let name = f.create().await;
    f.cfg.limits = Limits::default();
    let result = f.call(Some(&name), Action::Run("again".into())).await.unwrap();
    assert_eq!(result.machine.unwrap().limits, custom);
    assert_eq!(f.calls(), ["create", "start", "exec"]);
}

#[tokio::test]
async fn manager_uses_the_panels_machine_and_never_launches_a_prompt() {
    let f = Fixture::new();
    let root = f.root.join("store");
    let folder = f.root.join("my repo");
    let call = |action| manager_session(&root, &f.rt, &f.cfg, folder.to_str().unwrap(), action);
    assert!(call(Action::Refresh).await.unwrap().is_null());
    assert!(call(Action::Resume).await.is_err());
    let name = call(Action::Create).await.unwrap()["name"].as_str().unwrap().to_owned();
    fs::write(f.root.join("state"), "stopped").unwrap();
    assert_eq!(call(Action::Start).await.unwrap()["status"], "running");
    let summary = call(Action::Refresh).await.unwrap();
    assert_eq!(summary["name"], name);
    assert_eq!(summary["limits"]["memoryMiB"], 2048);
    assert_eq!(summary["network"], "offline");
    assert_eq!(summary["mount"], "read-only");
    assert!(summary.get("owner").is_none());
    assert!(call(Action::Run("blocked".into())).await.is_err());
    assert_eq!(call(Action::Suspend).await.unwrap()["status"], "suspended");
    assert_eq!(call(Action::Resume).await.unwrap()["status"], "running");
    assert!(call(Action::Destroy).await.unwrap().is_null());
    assert_eq!(f.calls(), ["create", "start", "start", "pause", "resume", "stop", "rm"]);
}

#[tokio::test]
async fn manager_inventory_lists_managed_and_leftover_machines_with_disk_use() {
    use serde_json::json;
    let f = Fixture::new();
    let name = f.create().await;
    let root = f.root.join("store");
    let folder = f.root.join("my repo").to_string_lossy().into_owned();
    let mut entries: Vec<Value> = serde_json::from_str(&listing(&f.rt).await.unwrap()).unwrap();
    let mut leftover = entries[0].clone();
    leftover["name"] = json!("hexu-leftover");
    leftover["state"] = json!("stopped");
    leftover["shared_folders"][0]["host"] = json!("/gone");
    entries.push(leftover);
    entries.push(json!({"name":"outside","state":"running","image":"docker.io/library/alpine"}));

    let machines = management::inventory(&root, &[("ws".into(), folder.clone())], &entries, None);
    let owned = machines.iter().find(|m| m["name"] == name).unwrap();
    assert_eq!(owned["managed"], true);
    assert_eq!(owned["orphaned"], false);
    assert_eq!(owned["workspaceId"], "ws");
    assert_eq!(owned["workspace"], folder);
    assert_eq!(owned["image"], "guest");
    assert_eq!(owned["limits"]["diskGiB"], 10);
    let leftover = machines.iter().find(|m| m["name"] == "hexu-leftover").unwrap();
    assert_eq!(leftover["orphaned"], true);
    assert_eq!(leftover["status"], "stopped");
    assert_eq!(leftover["workspace"], "/gone");
    assert!(leftover["workspaceId"].is_null());
    assert_eq!(machines.len(), 3);
    assert_eq!(management::disk_use(&f.rt, &name).await, Some(0));
    fs::create_dir(f.root.join("disk")).unwrap();
    fs::write(f.root.join("disk/storage.raw"), [1; 8192]).unwrap();
    use std::os::unix::fs::MetadataExt as _;
    let bytes = fs::metadata(f.root.join("disk/storage.raw")).unwrap().blocks() * 512;
    assert_eq!(management::disk_use(&f.rt, &name).await, Some(bytes));
}

#[tokio::test]
async fn manager_tasks_stream_cancel_and_remove_only_disposable_machines() {
    use crate::microvm::task::Tasks;
    let f = Fixture::new();
    let name = f.create().await;
    let mut tasks = Tasks::default();
    let start = |tasks: &mut Tasks, id: &str, persistent: bool, prompt: &str, writable: bool| {
        let rt = f.rt.clone();
        let cfg = Settings { persistent, writable, ..f.cfg.clone() };
        let root = f.root.join("store");
        let folder = f.root.join("my repo").to_string_lossy().into_owned();
        let argv = run::harness(&cfg, prompt.into()).unwrap();
        let key = id.to_owned();
        tasks.spawn(egui::Context::default(), id.into(), "ws".into(), persistent, move |executor, reporter, cancel| {
            executor.block_on(manager_task(&root, &rt, &cfg, &folder, &key, &argv, reporter, cancel))
        }).unwrap();
    };
    start(&mut tasks, "running", true, "hello", false);
    assert_eq!(wait_task(&tasks, "running", "succeeded").await["exitCode"], 0);
    let tail = tasks.query("running", true, false, false).unwrap();
    assert_eq!(tail["untrusted"], true);
    assert_eq!(tail["output"], "hello");
    start(&mut tasks, "higher", true, "bad policy", true);
    assert!(wait_task(&tasks, "higher", "failed").await["error"].as_str().unwrap().contains("policy"));
    assert_eq!(f.calls(), ["create", "start", "exec"]);

    fs::write(f.root.join("wait-task"), "").unwrap();
    start(&mut tasks, "cancelled", true, "cancel me", false);
    tokio::time::timeout(Duration::from_secs(5), async {
        while tasks.query("cancelled", true, false, false).unwrap()["output"] != "running\n" {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }).await.unwrap();
    assert_eq!(tasks.query("cancelled", false, true, true).unwrap()["status"], "running");
    assert_eq!(tasks.query("cancelled", false, true, false).unwrap()["status"], "cancelling");
    wait_task(&tasks, "cancelled", "cancelled").await;
    assert_eq!(fs::read_to_string(f.root.join("state")).unwrap().trim(), "running");
    fs::remove_file(f.root.join("wait-task")).unwrap();
    f.call(Some(&name), Action::Destroy).await.unwrap();

    start(&mut tasks, "once", false, "one shot", false);
    wait_task(&tasks, "once", "succeeded").await;
    assert_eq!(tasks.query("once", true, false, false).unwrap()["output"], "one shot");
    assert!(!f.root.join("state").exists());
    assert!(!f.root.join("store/tasks/once").exists());
}

async fn wait_task(tasks: &crate::microvm::task::Tasks, id: &str, wanted: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let status = tasks.query(id, false, false, false).unwrap();
            if status["status"] == wanted {
                return status;
            }
            assert!(!matches!(status["status"].as_str(), Some("succeeded" | "cancelled" | "failed")), "{status}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }).await.unwrap()
}
