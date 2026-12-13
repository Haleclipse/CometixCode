//! Maps to: CC `components/messages/teamMemSaved.ts:1-19`.
//!
//! This remains a plain helper rather than an iocraft component, matching the
//! official compiler-hoisting boundary behind the TEAMMEM build feature.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamMemSavedPart {
    pub segment: String,
    pub count: usize,
}

pub fn team_mem_saved_part(team_count: Option<usize>) -> Option<TeamMemSavedPart> {
    let count = team_count.unwrap_or(0);
    if count == 0 {
        return None;
    }
    Some(TeamMemSavedPart {
        segment: format!(
            "{count} team {}",
            if count == 1 { "memory" } else { "memories" }
        ),
        count,
    })
}
