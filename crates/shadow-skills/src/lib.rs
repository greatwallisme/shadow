//! Agent Skills (contract 017).
//!
//! SKILL.md discovery + frontmatter parsing ([`SkillLoader`], [`Skill`]),
//! incremental `skill_listing` injection with `sentSkillNames` dedup
//! ([`SkillManager`]), conditional activation via gitignore-style `paths`, and
//! dual invocation gating (`user-invocable` / `disable-model-invocation`).

mod discovery;
mod manager;
mod skill;

pub use discovery::SkillLoader;
pub use manager::{LISTING_MARKER, SkillListing, SkillManager};
pub use skill::{Skill, SkillError, parse_skill};

#[cfg(test)]
mod tests;
