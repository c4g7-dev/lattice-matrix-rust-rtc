// Copyright 2026 Element Creations Ltd.
//
// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-Element-Commercial
// Please see LICENSE in the repository root for full details.

//! InterCom: which of a member's publications is each of their screen shares.

use std::collections::HashMap;

use matrix_rtc_transport::MediaStreamKind;

/// InterCom: the publication that is each remote member's share of a number,
/// per room.
///
/// The desktop sends each share number once, but a receiver keeps to the rule
/// element-call applies (`screenSharesOf` in its `sdk/src/utils/shares.ts`):
/// of two pictures, or two sounds, of one member under one number, only the
/// first counts. The other is ignored: never subscribed, never a stream, so no
/// tile and no sound. That covers a second share with no number while the
/// first runs too. A publication that ends frees its number, for the next one
/// of that number. Every other kind is one per member and is not held here.
#[derive(Debug, Default)]
pub(crate) struct ShareClaims {
    /// The publication (track sid) holding each member's share kind.
    holders: HashMap<(String, MediaStreamKind), String>,
}

impl ShareClaims {
    /// Whether publication `sid` of `identity`, of `kind`, is received: any
    /// kind but a share's, or the share its number belongs to, which it takes
    /// when no other publication holds it.
    pub(crate) fn claim(&mut self, identity: &str, kind: MediaStreamKind, sid: &str) -> bool {
        if kind.screen_share_number().is_none() {
            return true;
        }
        let holder = self
            .holders
            .entry((identity.to_owned(), kind))
            .or_insert_with(|| sid.to_owned());
        holder == sid
    }

    /// Whether publication `sid` of `identity`, of `kind`, is a second one of
    /// a share number another holds. Takes nothing.
    pub(crate) fn is_ignored(&self, identity: &str, kind: MediaStreamKind, sid: &str) -> bool {
        self.holders
            .get(&(identity.to_owned(), kind))
            .is_some_and(|holder| holder != sid)
    }

    /// Publication `sid` is gone: the number it held, if it held one, is free.
    /// Returns whether it held one.
    pub(crate) fn release(&mut self, identity: &str, kind: MediaStreamKind, sid: &str) -> bool {
        let key = (identity.to_owned(), kind);
        let held = self.holders.get(&key).is_some_and(|holder| holder == sid);
        if held {
            self.holders.remove(&key);
        }
        held
    }

    /// `identity` left the room: every number it held is free.
    pub(crate) fn forget(&mut self, identity: &str) {
        self.holders.retain(|(who, _), _| who != identity);
    }
}

#[cfg(test)]
mod tests {
    use super::ShareClaims;
    use matrix_rtc_transport::MediaStreamKind::*;

    #[test]
    fn the_first_publication_of_a_share_number_is_kept_and_a_second_ignored() {
        let mut claims = ShareClaims::default();
        assert!(claims.claim("ada", ScreenShare2, "TR_first"));
        assert!(!claims.claim("ada", ScreenShare2, "TR_second"));
        // Asked again, each keeps its answer.
        assert!(claims.claim("ada", ScreenShare2, "TR_first"));
        assert!(claims.is_ignored("ada", ScreenShare2, "TR_second"));
        assert!(!claims.is_ignored("ada", ScreenShare2, "TR_first"));
    }

    #[test]
    fn a_second_unnamed_share_is_ignored_while_the_first_runs_and_its_sound_too() {
        let mut claims = ShareClaims::default();
        assert!(claims.claim("ada", ScreenShare, "TR_video"));
        assert!(claims.claim("ada", ScreenShareAudio, "TR_audio"));
        assert!(!claims.claim("ada", ScreenShare, "TR_video_again"));
        assert!(!claims.claim("ada", ScreenShareAudio, "TR_audio_again"));
    }

    #[test]
    fn numbers_kinds_and_members_are_held_apart() {
        let mut claims = ShareClaims::default();
        assert!(claims.claim("ada", ScreenShare, "TR_1"));
        assert!(claims.claim("ada", ScreenShare2, "TR_2"));
        assert!(claims.claim("ada", ScreenShareAudio2, "TR_2a"));
        assert!(claims.claim("ben", ScreenShare2, "TR_ben"));
    }

    #[test]
    fn a_kind_one_per_member_is_never_held() {
        let mut claims = ShareClaims::default();
        for kind in [Microphone, Camera, Data] {
            assert!(claims.claim("ada", kind, "TR_a"));
            assert!(claims.claim("ada", kind, "TR_b"));
            assert!(!claims.is_ignored("ada", kind, "TR_b"));
        }
    }

    #[test]
    fn a_number_freed_by_its_holder_goes_to_the_next_publication() {
        let mut claims = ShareClaims::default();
        claims.claim("ada", ScreenShare2, "TR_first");
        // An ignored one going frees nothing.
        assert!(!claims.release("ada", ScreenShare2, "TR_second"));
        assert!(claims.is_ignored("ada", ScreenShare2, "TR_second"));

        assert!(claims.release("ada", ScreenShare2, "TR_first"));
        assert!(!claims.is_ignored("ada", ScreenShare2, "TR_second"));
        assert!(claims.claim("ada", ScreenShare2, "TR_second"));
    }

    #[test]
    fn a_member_who_leaves_frees_every_number() {
        let mut claims = ShareClaims::default();
        claims.claim("ada", ScreenShare, "TR_1");
        claims.claim("ada", ScreenShare3, "TR_3");
        claims.claim("ben", ScreenShare, "TR_ben");
        claims.forget("ada");
        assert!(claims.claim("ada", ScreenShare, "TR_new"));
        assert!(claims.claim("ada", ScreenShare3, "TR_new3"));
        assert!(claims.is_ignored("ben", ScreenShare, "TR_other"));
    }
}
