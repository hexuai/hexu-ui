use super::*;
use crate::config::AppConfig;

#[test]
fn microvm_config_defaults_and_ignores_legacy_backend() {
    let old: AppConfig = serde_json::from_str("{}").unwrap();
    assert_eq!(old.microvm, Settings::default());
    assert!(!old.microvm.enabled && !old.microvm.writable);
    for backend in [
        "auto",
        "smolVm",
        "firecracker",
        "tart",
        "dockerSandbox",
        "appleContainer",
        "libkrun",
        "edera",
        "lima",
        "custom",
        "future",
    ] {
        let config: AppConfig = serde_json::from_value(serde_json::json!({
            "microvm": {"enabled": true, "backend": backend, "offline": true, "custom": "/bin/host",
                "extraArgs": ["legacy"], "image": "trusted:1"}
        }))
        .unwrap();
        assert!(config.microvm.enabled && config.microvm.offline);
        assert_eq!(config.microvm.image, "trusted:1");
        let saved = serde_json::to_value(&config).unwrap();
        assert!(saved["microvm"].get("backend").is_none());
        assert!(saved["microvm"].get("custom").is_none());
        let restored: AppConfig = serde_json::from_value(saved).unwrap();
        assert_eq!(restored.microvm, config.microvm);
    }
}

fn runtime() -> Runtime {
    Runtime { program: "/runtime".into(), smol: smol::Support { allow: true, sessions: true, ram: true } }
}

fn args(cmd: &tokio::process::Command) -> Vec<String> {
    cmd.as_std().get_args().map(|s| s.to_str().unwrap().to_owned()).collect()
}

#[test]
fn workspace_and_prompt_are_data_and_no_shell_or_secrets_are_forwarded() {
    let path = "/tmp/a $(touch x) ' & ;";
    let prompt = "line one\n$(touch x) & ' --mount /";
    let mut cfg = Settings { image: "local:one".into(), ..Settings::default() };
    let argv = run::harness(&cfg, prompt.into()).unwrap();
    for offline in [false, true] {
        cfg.offline = offline;
        cfg.writable = offline;
        let cmd = run::direct(&runtime(), &cfg, path, &argv).unwrap();
        let params = args(&cmd);
        assert_eq!(&params[..2], ["machine", "run"]);
        assert!(params.ends_with(&argv));
        assert_eq!(params.iter().filter(|a| a.contains(path)).count(), 1);
        assert!(params.contains(&format!("{path}:/workspace{}", if cfg.writable { "" } else { ":ro" })));
        assert_eq!(params.contains(&"--net".into()), !offline);
        assert_eq!(params.contains(&"--block-private".into()), !offline);
        assert!(!params.iter().any(|a| a == "-c" || a == "--env"));
        assert!(
            cmd.as_std()
                .get_envs()
                .all(|(key, _)| { !matches!(key.to_str(), Some("SSH_AUTH_SOCK" | "GITHUB_TOKEN" | "PASEO_HOME")) })
        );
    }
    assert!(run::direct(&runtime(), &cfg, "/tmp/evil:/root", &argv).is_err());
}

#[test]
fn malformed_commands_and_flag_prompts_never_become_runtime_options() {
    for harness in ["not JSON", "[]", r#"["--help"]"#, r#"["X=y"]"#, r#"["guest","\u0000"]"#] {
        assert!(run::harness(&Settings { harness: harness.into(), ..Settings::default() }, "test".into()).is_err());
    }
    for prompt in ["", "--help", "a\0b"] {
        assert!(run::harness(&Settings::default(), prompt.into()).is_err());
    }
}

#[test]
fn test_build_never_probes_or_launches() {
    let ctx = egui::Context::default();
    assert!(check(ctx.clone()).get().unwrap().is_err());
    let cfg = Settings { enabled: true, ..Settings::default() };
    let job = smol::submit(ctx.clone(), runtime(), cfg.clone(), "/tmp".into(), None, smol::Action::Create);
    assert!(job.get().unwrap().as_ref().unwrap_err().contains("disabled"));
    let result = launch(ctx, runtime(), cfg, "/tmp".into(), "test".into());
    assert!(result.get().unwrap().as_ref().unwrap_err().contains("disabled"));
}

#[test]
fn smolvm_limits_round_trip_and_reach_the_cli() {
    let mut config: AppConfig = serde_json::from_str(r#"{"microvm":{"image":"guest"}}"#).unwrap();
    let custom = smol::Limits { cpus: 5, memory_mib: 3072, disk_gib: 24 };
    for (limits, numbers) in [(smol::Limits::default(), ["2", "2048", "10"]), (custom, ["5", "3072", "24"])] {
        config.microvm.limits = limits;
        config.microvm.persistent = true;
        let json = serde_json::to_value(&config).unwrap();
        assert_eq!(json["microvm"]["limits"]["memoryMiB"], limits.memory_mib);
        let cfg = serde_json::from_value::<AppConfig>(json).unwrap().microvm;
        assert_eq!(cfg, config.microvm);
        let cmd = run::direct(&runtime(), &cfg, "/repo", &["tool".into()]).unwrap();
        let params = args(&cmd);
        for (flag, n) in ["--cpus", "--mem", "--storage"].into_iter().zip(numbers) {
            assert!(params.windows(2).any(|pair| pair == [flag, n]));
        }
    }
    config.microvm.limits = smol::Limits { cpus: 0, memory_mib: 10, disk_gib: 999 };
    assert!(runtime().policy(&config.microvm).is_err());
    config.clamp();
    assert_eq!(config.microvm.limits, smol::Limits { cpus: 1, memory_mib: 512, disk_gib: 128 });
}

#[test]
fn default_image_uses_a_full_explicit_command_and_custom_images_keep_theirs() {
    let cfg = Settings::default();
    let argv = run::harness(&cfg, "Inspect this project".into()).unwrap();
    assert_eq!(argv, ["opencode", "run", "--", "Inspect this project"]);
    let params = args(&run::direct(&runtime(), &cfg, "/repo", &argv).unwrap());
    assert!(params.windows(2).any(|pair| pair == ["--image", DEFAULT_IMAGE]));
    assert!(params.ends_with(&["--", "opencode", "run", "--", "Inspect this project"].map(String::from)));
    assert_eq!(smol::persistent_workload(&cfg), ["--", "/bin/sleep", "infinity"]);

    let custom = Settings {
        image: "custom:1".into(),
        harness: r#"["custom","--format","json","--"]"#.into(),
        ..cfg
    };
    let argv = run::harness(&custom, "Inspect this project".into()).unwrap();
    assert_eq!(argv, ["custom", "--format", "json", "--", "Inspect this project"]);
    assert!(smol::persistent_workload(&custom).is_empty());
}

#[test]
fn default_image_test_run_is_read_only_and_offline() {
    let cfg = Settings { writable: true, offline: false, ..Settings::default() };
    let params = args(&run::test_command(&runtime(), cfg, "/tmp/empty").unwrap());
    assert!(params.windows(2).any(|pair| pair == ["--image", DEFAULT_IMAGE]));
    assert!(params.windows(2).any(|pair| pair == ["--volume", "/tmp/empty:/workspace:ro"]));
    assert!(params.ends_with(&["--", "opencode", "--version"].map(String::from)));
    assert!(!params.iter().any(|arg| arg == "--net" || arg == "--env"));
}

#[test]
fn optional_dockerfile_uses_the_bundled_digest_and_adds_only_guest_tools() {
    let dockerfile = include_str!("../../microvm/Dockerfile");
    let (source, digest) = DEFAULT_IMAGE.split_once('@').unwrap();
    let (repository, tag) = source.rsplit_once(':').unwrap();
    assert_eq!(tag, DEFAULT_IMAGE_VERSION);
    assert_eq!(dockerfile.lines().next().unwrap(), format!("FROM {repository}@{digest}"));
    let instructions: Vec<_> = dockerfile.lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#')).skip(1).collect();
    assert_eq!(instructions, [
        "RUN apk add --no-cache git curl ripgrep ca-certificates bash",
        r#"ENTRYPOINT ["/bin/sleep", "infinity"]"#,
    ]);
}
