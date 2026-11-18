//! Maps to: CC `components/messages/teamMemCollapsed.tsx`.

use crate::types::message::CollapsedReadSearchGroup;
use iocraft::prelude::StyledSegment;

/// Maps to: CC `teamMemCollapsed.tsx#checkHasTeamMemOps`.
pub fn check_has_team_mem_ops(message: &CollapsedReadSearchGroup) -> bool {
    message.team_memory_search_count > 0
        || message.team_memory_read_count > 0
        || message.team_memory_write_count > 0
}

fn bold(text: impl ToString) -> StyledSegment {
    let mut segment = StyledSegment::new(text);
    segment.styles.bold = Some(true);
    segment
}

/// Maps to: CC `teamMemCollapsed.tsx#TeamMemCountParts` — the team-memory
/// parts of the collapsed summary line, each part as the segments of its
/// `<Text>` (counts bold). `has_preceding_parts` decides the first part's
/// capitalization, as CC's `count` does; the caller separates parts with
/// `", "`.
pub fn team_mem_count_parts(
    message: &CollapsedReadSearchGroup,
    is_active_group: bool,
    has_preceding_parts: bool,
) -> Vec<Vec<StyledSegment>> {
    let mut parts = Vec::new();
    let verb = |count: usize,
                active_first: &'static str,
                active_next: &'static str,
                past_first: &'static str,
                past_next: &'static str|
     -> &'static str {
        match (is_active_group, count == 0) {
            (true, true) => active_first,
            (true, false) => active_next,
            (false, true) => past_first,
            (false, false) => past_next,
        }
    };
    let mut count = usize::from(has_preceding_parts);
    let read = message.team_memory_read_count;
    if read > 0 {
        let verb = verb(count, "Recalling", "recalling", "Recalled", "recalled");
        parts.push(vec![
            StyledSegment::new(format!("{verb} ")),
            bold(read),
            StyledSegment::new(format!(
                " team {}",
                if read == 1 { "memory" } else { "memories" }
            )),
        ]);
        count += 1;
    }
    if message.team_memory_search_count > 0 {
        let verb = verb(count, "Searching", "searching", "Searched", "searched");
        parts.push(vec![StyledSegment::new(format!("{verb} team memories"))]);
        count += 1;
    }
    let write = message.team_memory_write_count;
    if write > 0 {
        let verb = verb(count, "Writing", "writing", "Wrote", "wrote");
        parts.push(vec![
            StyledSegment::new(format!("{verb} ")),
            bold(write),
            StyledSegment::new(format!(
                " team {}",
                if write == 1 { "memory" } else { "memories" }
            )),
        ]);
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(parts: &[Vec<StyledSegment>]) -> Vec<String> {
        parts
            .iter()
            .map(|part| part.iter().map(|segment| segment.text.as_str()).collect())
            .collect()
    }

    #[test]
    fn team_memory_parts_preserve_case_order_and_pluralization() {
        let message = CollapsedReadSearchGroup {
            team_memory_read_count: 2,
            team_memory_search_count: 1,
            team_memory_write_count: 1,
            ..Default::default()
        };
        let parts = team_mem_count_parts(&message, false, false);
        assert_eq!(
            text(&parts),
            [
                "Recalled 2 team memories",
                "searched team memories",
                "wrote 1 team memory"
            ]
        );
        assert_eq!(parts[0][1].styles.bold, Some(true));
        let parts = team_mem_count_parts(&message, true, true);
        assert_eq!(text(&parts)[0], "recalling 2 team memories");
    }
}
