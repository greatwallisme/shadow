//! Skill injection: `skill_listing` attachment with `sentSkillNames` dedup and
//! dual invocation gating (contract 017).

use std::collections::BTreeMap;

use crate::skill::Skill;

/// The marker wrapping the injected skill descriptions.
pub const LISTING_MARKER: &str = "[skill_listing]";

/// One `skill_listing` injection: the descriptions of skills not yet sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillListing {
    /// The attachment text; empty when nothing new to announce.
    pub text: String,
    /// The skill names carried by this listing.
    pub names: Vec<String>,
}

/// Tracks sent skills and builds incremental `skill_listing` attachments.
#[derive(Debug, Clone)]
pub struct SkillManager {
    skills: Vec<Skill>,
    /// Skill name → body fingerprint of the last announced version.
    sent: BTreeMap<String, u64>,
}

impl SkillManager {
    /// Creates a manager over the discovered skills.
    #[must_use]
    pub fn new(skills: Vec<Skill>) -> Self {
        Self {
            skills,
            sent: BTreeMap::new(),
        }
    }

    /// The managed skills.
    #[must_use]
    pub fn skills(&self) -> &[Skill] {
        &self.skills
    }

    /// The skill with `name`, if any.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Skill> {
        self.skills.iter().find(|skill| skill.name == name)
    }

    /// Replaces the skill set (hot reload). The next injection announces only
    /// skills whose content changed.
    pub fn replace(&mut self, skills: Vec<Skill>) {
        self.skills = skills;
    }

    /// Builds the `skill_listing` attachment for this turn: the descriptions
    /// of skills not yet announced (or whose content changed), and marks them
    /// sent. A second call with no changes returns an empty listing.
    #[must_use]
    pub fn inject_skill_listing(&mut self) -> SkillListing {
        let mut lines = Vec::new();
        let mut names = Vec::new();
        for skill in &self.skills {
            // The announced content is the name + description + body; any of
            // them changing re-announces the skill.
            let fingerprint = fingerprint(&format!("{}|{}", skill.description, skill.body));
            if self.sent.get(&skill.name).copied() == Some(fingerprint) {
                continue;
            }
            self.sent.insert(skill.name.clone(), fingerprint);
            lines.push(format!("- {}: {}", skill.name, skill.description));
            names.push(skill.name.clone());
        }
        let text = if lines.is_empty() {
            String::new()
        } else {
            format!("{LISTING_MARKER}\n{}\n[/skill_listing]", lines.join("\n"))
        };
        SkillListing { text, names }
    }

    /// Drops every recorded sent name so the next round announces all skills
    /// again (`resetSentSkillNames`).
    pub fn reset_sent_skill_names(&mut self) {
        self.sent.clear();
    }

    /// True when the model may auto-invoke `name` (dual gating: a skill with
    /// `disable-model-invocation` is only reachable through an explicit
    /// `/skill-name` call).
    #[must_use]
    pub fn model_can_invoke(&self, name: &str) -> bool {
        self.get(name).is_none_or(Skill::model_invocable)
    }
}

/// A stable fingerprint of a skill body for change detection.
#[must_use]
fn fingerprint(body: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in body.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}
