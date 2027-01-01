/// The files of the bundled skills, by their path in a skills directory.
pub(crate) const SKILL_FILES: [(&str, &[u8]); 8] = [
    (
        "hexu-ui/SKILL.md",
        include_bytes!("../../skills/hexu-ui/SKILL.md"),
    ),
    (
        "hexu-ui-tabbar/SKILL.md",
        include_bytes!("../../skills/hexu-ui-tabbar/SKILL.md"),
    ),
    (
        "hexu-ui-plugin/SKILL.md",
        include_bytes!("../../skills/hexu-ui-plugin/SKILL.md"),
    ),
    (
        "hexu-ui-plugin/scripts/preview.ts",
        include_bytes!("../../skills/hexu-ui-plugin/scripts/preview.ts"),
    ),
    (
        "hexu-tidy/SKILL.md",
        include_bytes!("../../skills/hexu-tidy/SKILL.md"),
    ),
    (
        "hexu-tidy/scripts/tidy.ts",
        include_bytes!("../../skills/hexu-tidy/scripts/tidy.ts"),
    ),
    (
        "hexu-ui-bug-triage/SKILL.md",
        include_bytes!("../../skills/hexu-ui-bug-triage/SKILL.md"),
    ),
    (
        "hexu-ui-bug-fix/SKILL.md",
        include_bytes!("../../skills/hexu-ui-bug-fix/SKILL.md"),
    ),
];

pub(crate) const HOME_ROOTS: &[&str] = &[
    ".gemini/config/skills",
    ".gemini/antigravity/skills",
    ".gemini/antigravity-cli/skills",
];

pub(crate) const ROOTS: &[&str] = &[
    ".agents/skills",
    ".agent/skills",
    ".codex/skills",
    ".claude/skills",
    ".gemini/skills",
    ".config/opencode/skills",
    ".config/opencode/skill",
    ".opencode/skills",
    ".opencode/skill",
    ".cursor/skills",
    ".github/skills",
    ".windsurf/skills",
    ".kiro/skills",
    ".copilot/skills",
    ".microagent/skills",
];

/// Renamed bundled skills mapped from their legacy name to their current canonical name.
#[allow(dead_code)]
pub(crate) const LEGACY_SKILL_ALIASES: &[(&str, &str)] = &[("paseo-tidy", "hexu-tidy")];

#[allow(dead_code)]
pub(crate) fn canonical_skill_name(name: &str) -> &str {
    LEGACY_SKILL_ALIASES
        .iter()
        .find_map(|&(legacy, canonical)| (legacy == name).then_some(canonical))
        .unwrap_or(name)
}

pub(crate) fn is_release_skill(name: &str) -> bool {
    matches!(name, "hexu" | "paseo")
        || name.starts_with("hexu-")
        || name.starts_with("paseo-")
}

pub(crate) const MANIFEST: &str = ".hexu-managed-files.json";
#[allow(dead_code)]
pub(crate) const LEGACY_MANIFEST: &str = ".paseo-managed-files.json";
#[allow(dead_code)]
pub(crate) const MANIFESTS: [&str; 2] = [MANIFEST, LEGACY_MANIFEST];

#[allow(dead_code)]
pub(crate) fn is_manifest_file(path: &std::path::Path) -> bool {
    MANIFESTS.iter().any(|name| path == std::path::Path::new(name))
}

#[derive(Default)]
pub(crate) struct Frontmatter {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) version: String,
}

pub(crate) fn parse_frontmatter(text: &str) -> Frontmatter {
    let mut out = Frontmatter::default();
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    if lines.next().map(str::trim) != Some("---") {
        return out;
    }
    let mut current: u8 = 0;
    let mut metadata = false;
    let mut has_version = false;
    for line in lines.take_while(|line| line.trim() != "---") {
        if line.starts_with(char::is_whitespace) {
            let trimmed = line.trim();
            match current {
                1 => {
                    if !out.name.is_empty() {
                        out.name.push(' ');
                    }
                    out.name.push_str(trimmed);
                }
                2 => {
                    if !out.description.is_empty() {
                        out.description.push(' ');
                    }
                    out.description.push_str(trimmed);
                }
                3 => {
                    if !out.version.is_empty() {
                        out.version.push(' ');
                    }
                    out.version.push_str(trimmed);
                }
                _ if metadata && !has_version => {
                    if let Some(version) = trimmed.strip_prefix("version:") {
                        out.version = version.trim().trim_matches(['"', '\'']).to_owned();
                        has_version = true;
                    }
                }
                _ => {}
            }
            continue;
        }
        current = 0;
        metadata = line.trim_end() == "metadata:";
        if let Some((key, value)) = line.split_once(':') {
            let slot = match key {
                "name" => 1u8,
                "description" => 2u8,
                "version" => 3u8,
                _ => continue,
            };
            let value = value.trim();
            let block = matches!(value, ">" | ">-" | ">+" | "|" | "|-" | "|+");
            let val = if block {
                String::new()
            } else {
                value.trim_matches(['"', '\'']).to_owned()
            };
            match slot {
                1 => out.name = val,
                2 => out.description = val,
                3 => {
                    out.version = val;
                    has_version = true;
                }
                _ => {}
            }
            if block || value.is_empty() {
                current = slot;
            }
        }
    }
    out
}
