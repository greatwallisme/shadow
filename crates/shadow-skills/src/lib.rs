//! Agent Skills (contract 017).
//!
//! SKILL.md discovery + frontmatter parsing ([`SkillLoader`], [`Skill`]),
//! conditional activation via path scopes, same-name resolution (project
//! wins) and dual invocation gating (`user-invocable` /
//! `disable-model-invocation`). The model-facing listing is the static
//! system-prompt layer rendered by `shadow-core::prompt` (contract 171,
//! snapshot discipline) — there is no incremental injection channel.

mod discovery;
mod skill;

pub use discovery::SkillLoader;
pub use skill::{Skill, SkillError, parse_skill};

#[cfg(test)]
mod tests;
