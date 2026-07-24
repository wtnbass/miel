use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use git2::Repository;
use serde_json::{Value, json};

const SKILL: &str = include_str!("../assets/miel-skill.md");
// miel wait / miel done --wait は skill のループが毎ラウンド実行するため、
// Claude Code の permission プロンプトを都度出させないよう allow-list へ仕込む。
const CLAUDE_PERMISSIONS_ALLOW: [&str; 2] = ["Bash(miel wait:*)", "Bash(miel done:*)"];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SkillTarget {
    Claude,
    Codex,
}

impl SkillTarget {
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "claude" => Ok(Self::Claude),
            "codex" => Ok(Self::Codex),
            _ => bail!("unknown skill target {value:?}; expected claude or codex"),
        }
    }

    fn relative_path(self) -> &'static str {
        match self {
            Self::Claude => ".claude/skills/miel/SKILL.md",
            Self::Codex => ".codex/skills/miel/SKILL.md",
        }
    }
}

// project は repository workdir、user は $HOME を基準にする。
// 既定は project であり、user は明示的な `--user` でのみ選ばれる (ADR 0008)。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SkillScope {
    Project,
    User,
}

pub fn install(
    repo: &Repository,
    target: SkillTarget,
    scope: SkillScope,
    force: bool,
) -> Result<PathBuf> {
    let root = match scope {
        SkillScope::Project => repo.workdir().context("bare repository")?.to_path_buf(),
        SkillScope::User => PathBuf::from(env::var_os("HOME").context("HOME is not set")?),
    };
    install_for_root(&root, target, force)
}

fn install_for_root(root: &Path, target: SkillTarget, force: bool) -> Result<PathBuf> {
    let path = root.join(target.relative_path());
    match fs::read_to_string(&path) {
        Ok(existing) if existing == SKILL => {
            if target == SkillTarget::Claude {
                allow_claude_permissions(root)?;
            }
            return Ok(path);
        }
        Ok(_) if !force => {
            bail!(
                "{} already exists with different content; use --force to replace it",
                path.display()
            )
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }

    let parent = path.parent().context("skill path has no parent")?;
    fs::create_dir_all(parent)?;
    let temporary = parent.join(".SKILL.md.tmp");
    fs::write(&temporary, SKILL)?;
    fs::rename(temporary, &path)?;

    if target == SkillTarget::Claude {
        allow_claude_permissions(root)?;
    }
    Ok(path)
}

// `.claude/settings.json` の permissions.allow に miel wait / miel done を追記する。
// 既存の設定は保持し、force の有無に関わらず常に行う冪等なマージ操作とする。
// root は project scope なら repository workdir、user scope なら $HOME。
fn allow_claude_permissions(root: &Path) -> Result<()> {
    let path = root.join(".claude/settings.json");
    let mut settings: Value = match fs::read_to_string(&path) {
        Ok(existing) => serde_json::from_str(&existing)
            .with_context(|| format!("{} is not valid JSON", path.display()))?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(err) => return Err(err.into()),
    };

    let object = settings
        .as_object_mut()
        .with_context(|| format!("{} is not a JSON object", path.display()))?;
    let permissions = object
        .entry("permissions")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .with_context(|| format!("{}: .permissions is not a JSON object", path.display()))?;
    let allow = permissions
        .entry("allow")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .with_context(|| format!("{}: .permissions.allow is not a JSON array", path.display()))?;

    let mut changed = false;
    for pattern in CLAUDE_PERMISSIONS_ALLOW {
        let present = allow.iter().any(|value| value.as_str() == Some(pattern));
        if !present {
            allow.push(Value::String(pattern.to_string()));
            changed = true;
        }
    }
    if !changed {
        return Ok(());
    }

    let parent = path.parent().context("settings path has no parent")?;
    fs::create_dir_all(parent)?;
    let rendered = serde_json::to_string_pretty(&settings)?;
    let temporary = parent.join(".settings.json.tmp");
    fs::write(&temporary, format!("{rendered}\n"))?;
    fs::rename(temporary, &path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn skill_frontmatter(skill: &str) -> BTreeMap<&str, &str> {
        let content = skill.strip_prefix("---\n").expect("YAML frontmatter start");
        let (frontmatter, body) = content.split_once("\n---\n").expect("YAML frontmatter end");
        assert!(!body.trim().is_empty(), "skill body is empty");

        frontmatter
            .lines()
            .map(|line| line.split_once(": ").expect("frontmatter key-value pair"))
            .collect()
    }

    #[test]
    fn bundled_skill_has_valid_frontmatter_and_review_triggers() {
        let frontmatter = skill_frontmatter(SKILL);
        assert_eq!(
            frontmatter.keys().copied().collect::<Vec<_>>(),
            vec!["description", "name"]
        );

        let name = frontmatter["name"];
        assert_eq!(name, "miel");
        assert!(name.len() <= 64);
        assert!(
            name.chars()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
        );
        assert!(!name.starts_with('-') && !name.ends_with('-') && !name.contains("--"));

        let description = frontmatter["description"];
        assert!(!description.is_empty() && description.len() <= 1024);
        assert!(!description.contains(['<', '>']));
        assert!(description.contains("explicitly asks to review changes with miel"));
        assert!(description.contains("wait for or monitor miel review events"));
        assert!(description.contains("Do not use it merely because"));
        assert!(description.contains("repository or project is named miel"));
    }

    #[test]
    fn checked_in_codex_skill_matches_bundle() {
        let codex_skill = include_str!("../.codex/skills/miel/SKILL.md");
        assert_eq!(codex_skill, SKILL);
    }

    #[test]
    fn installs_for_claude_and_codex() {
        let dir = tempfile::tempdir().unwrap();
        let claude = install_for_root(dir.path(), SkillTarget::Claude, false).unwrap();
        let codex = install_for_root(dir.path(), SkillTarget::Codex, false).unwrap();
        assert_eq!(claude, dir.path().join(".claude/skills/miel/SKILL.md"));
        assert_eq!(codex, dir.path().join(".codex/skills/miel/SKILL.md"));
        assert_eq!(fs::read_to_string(claude).unwrap(), SKILL);
        assert_eq!(fs::read_to_string(codex).unwrap(), SKILL);
    }

    #[test]
    fn identical_content_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let first = install_for_root(dir.path(), SkillTarget::Codex, false).unwrap();
        let second = install_for_root(dir.path(), SkillTarget::Codex, false).unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn protects_changes_unless_forced() {
        let dir = tempfile::tempdir().unwrap();
        let path = install_for_root(dir.path(), SkillTarget::Claude, false).unwrap();
        fs::write(&path, "custom").unwrap();
        assert!(install_for_root(dir.path(), SkillTarget::Claude, false).is_err());
        install_for_root(dir.path(), SkillTarget::Claude, true).unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), SKILL);
    }

    #[test]
    fn bare_repository_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init_bare(dir.path()).unwrap();
        assert!(install(&repo, SkillTarget::Claude, SkillScope::Project, false).is_err());
    }

    fn read_settings(dir: &Path) -> Value {
        let raw = fs::read_to_string(dir.join(".claude/settings.json")).unwrap();
        serde_json::from_str(&raw).unwrap()
    }

    #[test]
    fn claude_install_allows_wait_and_done() {
        let dir = tempfile::tempdir().unwrap();
        install_for_root(dir.path(), SkillTarget::Claude, false).unwrap();
        let settings = read_settings(dir.path());
        let allow = settings["permissions"]["allow"].as_array().unwrap();
        for pattern in CLAUDE_PERMISSIONS_ALLOW {
            assert!(
                allow.iter().any(|value| value == pattern),
                "{pattern} missing"
            );
        }
    }

    #[test]
    fn codex_install_does_not_touch_claude_settings() {
        let dir = tempfile::tempdir().unwrap();
        install_for_root(dir.path(), SkillTarget::Codex, false).unwrap();
        assert!(!dir.path().join(".claude/settings.json").exists());
    }

    #[test]
    fn claude_permissions_merge_preserves_existing_settings() {
        let dir = tempfile::tempdir().unwrap();
        let settings_path = dir.path().join(".claude/settings.json");
        fs::create_dir_all(settings_path.parent().unwrap()).unwrap();
        fs::write(
            &settings_path,
            r#"{"permissions":{"allow":["Bash(cargo test:*)"]},"otherKey":"value"}"#,
        )
        .unwrap();

        install_for_root(dir.path(), SkillTarget::Claude, false).unwrap();

        let settings = read_settings(dir.path());
        assert_eq!(settings["otherKey"], "value");
        let allow = settings["permissions"]["allow"].as_array().unwrap();
        assert!(allow.iter().any(|value| value == "Bash(cargo test:*)"));
        for pattern in CLAUDE_PERMISSIONS_ALLOW {
            assert!(
                allow.iter().any(|value| value == pattern),
                "{pattern} missing"
            );
        }
    }

    #[test]
    fn claude_permissions_merge_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        install_for_root(dir.path(), SkillTarget::Claude, false).unwrap();
        install_for_root(dir.path(), SkillTarget::Claude, false).unwrap();

        let settings = read_settings(dir.path());
        let allow = settings["permissions"]["allow"].as_array().unwrap();
        for pattern in CLAUDE_PERMISSIONS_ALLOW {
            let count = allow.iter().filter(|value| *value == pattern).count();
            assert_eq!(count, 1, "{pattern} duplicated");
        }
    }

    #[test]
    fn claude_permissions_merge_rejects_invalid_json() {
        let dir = tempfile::tempdir().unwrap();
        let settings_path = dir.path().join(".claude/settings.json");
        fs::create_dir_all(settings_path.parent().unwrap()).unwrap();
        fs::write(&settings_path, "not json").unwrap();

        assert!(install_for_root(dir.path(), SkillTarget::Claude, false).is_err());
    }
}
