//! Group mention decision core.
//!
//! `resolve_group_mention_hit` answers one question for one fresh incoming
//! group message: is it addressed to this account, given the C7 range of its
//! group row, the C3 account scope it may inherit, the authoritative mention
//! flags of the stored message and the operator confirmations on file?
//!
//! Every "no" is fail-closed: an unreadable range follows C3, an unknown C3
//! narrows to the tightest scope, and a missing confirmation blocks the whole
//! `mentions_self_or_all` range.

use super::rules::{SupportGroupRange, SupportGroupScope};

/// Stable outcome codes for the mention decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupMentionReason {
    MentionSelf,
    MentionSelfOrAll,
    NoMention,
    NeedsAck,
}

impl GroupMentionReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MentionSelf => "mention_self",
            Self::MentionSelfOrAll => "mention_self_or_all",
            Self::NoMention => "no_mention",
            Self::NeedsAck => "needs_ack",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroupMentionHit {
    pub hit: bool,
    pub reason: GroupMentionReason,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct GroupMentionAck {
    pub account: bool,
    pub group: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct GroupMentionInput {
    pub range: SupportGroupRange,
    pub account_scope: SupportGroupScope,
    pub self_mention: Option<bool>,
    pub all: Option<bool>,
    pub ack: GroupMentionAck,
}

/// Table-testable mention decision. An invalid range follows C3; an invalid C3
/// fails closed to `mentions_self`.
pub fn resolve_group_mention_hit(input: GroupMentionInput) -> GroupMentionHit {
    let effective = match input.range {
        SupportGroupRange::Follow => input.account_scope,
        SupportGroupRange::MentionsSelf => SupportGroupScope::MentionsSelf,
        SupportGroupRange::MentionsSelfOrAll => SupportGroupScope::MentionsSelfOrAll,
    };
    let includes_everyone = effective == SupportGroupScope::MentionsSelfOrAll;
    if includes_everyone {
        let acknowledged = match input.range {
            SupportGroupRange::Follow => input.ack.account,
            _ => input.ack.group,
        };
        if !acknowledged {
            return GroupMentionHit {
                hit: false,
                reason: GroupMentionReason::NeedsAck,
            };
        }
    }
    if input.self_mention == Some(true) {
        return GroupMentionHit {
            hit: true,
            reason: if includes_everyone {
                GroupMentionReason::MentionSelfOrAll
            } else {
                GroupMentionReason::MentionSelf
            },
        };
    }
    if includes_everyone && input.all == Some(true) {
        return GroupMentionHit {
            hit: true,
            reason: GroupMentionReason::MentionSelfOrAll,
        };
    }
    GroupMentionHit {
        hit: false,
        reason: GroupMentionReason::NoMention,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn self_mention_hits_in_mentions_self_scope() {
        let hit = resolve_group_mention_hit(GroupMentionInput {
            range: SupportGroupRange::Follow,
            account_scope: SupportGroupScope::MentionsSelf,
            self_mention: Some(true),
            all: Some(false),
            ack: GroupMentionAck::default(),
        });
        assert!(hit.hit);
        assert_eq!(hit.reason, GroupMentionReason::MentionSelf);
    }

    #[test]
    fn all_requires_acknowledgement_and_blocks_everything_until_given() {
        let input = GroupMentionInput {
            range: SupportGroupRange::MentionsSelfOrAll,
            account_scope: SupportGroupScope::MentionsSelf,
            self_mention: Some(true),
            all: Some(true),
            ack: GroupMentionAck::default(),
        };
        let hit = resolve_group_mention_hit(input);
        assert!(!hit.hit);
        assert_eq!(hit.reason, GroupMentionReason::NeedsAck);
        // Group-scoped ack is the one that unlocks a group-level override.
        let hit = resolve_group_mention_hit(GroupMentionInput {
            ack: GroupMentionAck {
                account: false,
                group: true,
            },
            ..input
        });
        assert!(hit.hit);
        assert_eq!(hit.reason, GroupMentionReason::MentionSelfOrAll);
    }

    #[test]
    fn follow_uses_the_account_ack_key() {
        let input = GroupMentionInput {
            range: SupportGroupRange::Follow,
            account_scope: SupportGroupScope::MentionsSelfOrAll,
            self_mention: None,
            all: Some(true),
            ack: GroupMentionAck {
                account: false,
                group: true,
            },
        };
        assert_eq!(
            resolve_group_mention_hit(input).reason,
            GroupMentionReason::NeedsAck
        );
        let hit = resolve_group_mention_hit(GroupMentionInput {
            ack: GroupMentionAck {
                account: true,
                group: false,
            },
            ..input
        });
        assert!(hit.hit);
    }

    #[test]
    fn unmentioned_message_is_no_mention() {
        let hit = resolve_group_mention_hit(GroupMentionInput {
            range: SupportGroupRange::MentionsSelf,
            account_scope: SupportGroupScope::MentionsSelfOrAll,
            self_mention: Some(false),
            all: Some(false),
            ack: GroupMentionAck {
                account: true,
                group: true,
            },
        });
        assert!(!hit.hit);
        assert_eq!(hit.reason, GroupMentionReason::NoMention);
    }
}
