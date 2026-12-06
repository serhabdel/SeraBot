//! Team-room helpers for the console.
//!
//! The wire types and the client calls live in [`crate::api`]. This module
//! holds the small, visual-free helpers the UI needs: membership maths, the
//! list of bots that can still join, and the fixed class names from the
//! design system (§3.4 of `docs/desktop-redesign.md`).

use crate::{BotSummary, Team, TeamMember, TeamMode};

/// Fixed design-system class names used by the team surfaces.
pub const AVATAR_STACK_CLASS: &str = "avatar-stack";
pub const TEAM_CHIP_CLASS: &str = "team-chip";
pub const TEAM_CHIP_REMOVE_CLASS: &str = "team-chip remove";
pub const ROSTER_CLASS: &str = "roster";
pub const ROSTER_ROW_CLASS: &str = "roster-row";

/// True when the conversation id is a room, the only kind with a team.
pub fn is_room(conversation: &str) -> bool {
    crate::is_room_conversation(conversation)
}

/// The bot ids of a team, in the order the server returned them.
pub fn member_ids(team: &Team) -> Vec<String> {
    team.members
        .iter()
        .map(|member| member.bot.clone())
        .collect()
}

/// The member entry for one bot id.
pub fn member<'a>(team: &'a Team, bot: &str) -> Option<&'a TeamMember> {
    team.members.iter().find(|member| member.bot == bot)
}

/// Enabled bots that are not in the team yet, in fleet order.
pub fn available_bots(bots: &[BotSummary], team: &Team) -> Vec<String> {
    bots.iter()
        .filter(|bot| bot.enabled)
        .filter(|bot| member(team, &bot.id).is_none())
        .map(|bot| bot.id.clone())
        .collect()
}

/// The member list after adding one bot. `None` when the bot cannot join:
/// it is already a member, it is not a valid bot id, or the team is full.
pub fn with_member(team: &Team, bot: &str) -> Option<Vec<String>> {
    if !crate::valid_team_member(bot) || member(team, bot).is_some() {
        return None;
    }
    let mut members = member_ids(team);
    if members.len() >= crate::MAX_TEAM_MEMBERS {
        return None;
    }
    members.push(bot.to_owned());
    Some(members)
}

/// The member list after removing one bot. `None` when the bot is not a
/// member or when the team would become empty.
pub fn without_member(team: &Team, bot: &str) -> Option<Vec<String>> {
    member(team, bot)?;
    let members: Vec<String> = member_ids(team)
        .into_iter()
        .filter(|member| member != bot)
        .collect();
    if members.is_empty() {
        return None;
    }
    Some(members)
}

/// The team mode as the owner sees it.
pub fn mode_label(mode: TeamMode) -> &'static str {
    mode.label()
}

/// The members that are live right now.
pub fn live_members(team: &Team) -> Vec<&TeamMember> {
    team.members.iter().filter(|member| member.live).collect()
}

/// Parse `@mention` tokens from composer text for the @picker.
///
/// A mention is `'@'` followed by `[a-z0-9][a-z0-9-_]{0,31}` (1–32 chars).
/// Duplicates collapse, the first-seen order is kept, and only ids present
/// in `valid_ids` are returned. The scan is byte-based over ASCII, so
/// multibyte UTF-8 never produces a partial token.
pub fn parse_mentions(text: &str, valid_ids: &[String]) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'@' {
            i += 1;
            continue;
        }
        let start = i + 1;
        let mut end = start;
        if end < bytes.len() && (bytes[end].is_ascii_lowercase() || bytes[end].is_ascii_digit()) {
            end += 1;
            while end < bytes.len()
                && end - start < 32
                && (bytes[end].is_ascii_lowercase()
                    || bytes[end].is_ascii_digit()
                    || bytes[end] == b'-'
                    || bytes[end] == b'_')
            {
                end += 1;
            }
            let candidate = &text[start..end];
            if valid_ids.iter().any(|id| id == candidate)
                && !out.iter().any(|mention| mention == candidate)
            {
                out.push(candidate.to_owned());
            }
            i = end;
        } else {
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BotSummary;

    fn team_member(bot: &str, live: bool) -> TeamMember {
        TeamMember {
            bot: bot.into(),
            role: "specialist".into(),
            enabled: true,
            live,
        }
    }

    fn team() -> Team {
        Team {
            conversation_id: "room:review".into(),
            mode: TeamMode::Selected,
            members: vec![team_member("analyst", true), team_member("maker", false)],
            rules: String::new(),
        }
    }

    fn bot(id: &str, enabled: bool) -> BotSummary {
        BotSummary {
            id: id.into(),
            role: "specialist".into(),
            enabled,
            live: true,
            display_name: Some(id.into()),
            title: None,
            description: None,
            avatar: None,
            avatar_version: None,
            model: None,
            tools: Vec::new(),
            skills: Vec::new(),
            require_approval: Vec::new(),
            strict_tools: false,
            packs: Vec::new(),
        }
    }

    #[test]
    fn membership_maths_keep_the_server_order() {
        let team = team();
        assert_eq!(
            member_ids(&team),
            vec!["analyst".to_string(), "maker".to_string()]
        );
        assert!(member(&team, "maker").is_some());
        assert!(member(&team, "watcher").is_none());
        assert_eq!(live_members(&team).len(), 1);
        assert_eq!(mode_label(team.mode), "Selected");
    }

    #[test]
    fn add_and_remove_ignore_no_ops_and_invalid_bots() {
        let team = team();
        assert_eq!(
            with_member(&team, "watcher"),
            Some(vec![
                "analyst".to_string(),
                "maker".to_string(),
                "watcher".to_string()
            ])
        );
        assert_eq!(with_member(&team, "analyst"), None);
        assert_eq!(with_member(&team, "main"), None);
        assert_eq!(with_member(&team, "Analyst"), None);
        assert_eq!(
            without_member(&team, "maker"),
            Some(vec!["analyst".to_string()])
        );
        assert_eq!(without_member(&team, "watcher"), None);
        let solo = Team {
            conversation_id: "room:solo".into(),
            mode: TeamMode::All,
            members: vec![team_member("analyst", true)],
            rules: String::new(),
        };
        assert_eq!(without_member(&solo, "analyst"), None);
    }

    #[test]
    fn available_bots_skip_disabled_and_current_members() {
        let team = team();
        let bots = vec![
            bot("analyst", true),
            bot("maker", true),
            bot("watcher", true),
            bot("idle", false),
        ];
        assert_eq!(available_bots(&bots, &team), vec!["watcher".to_string()]);
    }

    #[test]
    fn only_rooms_carry_a_team() {
        assert!(is_room("room:review"));
        assert!(!is_room("windows-owner"));
        assert!(!is_room("grp:ops"));
        assert!(!is_room("dir:analyst"));
    }

    #[test]
    fn mentions_are_parsed_deduped_ordered_and_filtered() {
        let valid = vec![
            "analyst".to_string(),
            "maker-2".to_string(),
            "watcher".to_string(),
        ];
        assert_eq!(
            parse_mentions("hey @analyst and @maker-2, cc @analyst @watcher", &valid),
            vec![
                "analyst".to_string(),
                "maker-2".to_string(),
                "watcher".to_string()
            ]
        );
        // Unknown ids and non-slug tokens are dropped.
        assert_eq!(
            parse_mentions("@ghost @Analyst @analyst! @", &valid),
            vec!["analyst".to_string()]
        );
        // '@' followed by a non [a-z0-9] char starts no token.
        assert!(parse_mentions("email a@b.example @-x @_y", &valid).is_empty());
        assert!(parse_mentions("", &valid).is_empty());
        // Underscores are allowed after the first char.
        let with_underscore = vec!["bot_1".to_string()];
        assert_eq!(
            parse_mentions("ping @bot_1 now", &with_underscore),
            vec!["bot_1".to_string()]
        );
        // The token stops at 32 chars: a 33-char run is truncated and only
        // matches when the 32-char prefix is a valid id.
        let long = vec!["a".repeat(32)];
        assert_eq!(
            parse_mentions(&format!("@{}", "a".repeat(33)), &long),
            vec!["a".repeat(32)]
        );
        assert!(parse_mentions(&format!("@{}", "a".repeat(33)), &valid).is_empty());
        // Multibyte text around a mention never breaks the scan.
        assert_eq!(
            parse_mentions("héllo @analyst wörld", &valid),
            vec!["analyst".to_string()]
        );
    }
}
