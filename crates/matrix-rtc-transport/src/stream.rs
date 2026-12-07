// Copyright 2026 Element Creations Ltd.
//
// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-Element-Commercial
// Please see LICENSE in the repository root for full details.

//! The kinds of media stream a member publishes, the one vocabulary transports,
//! constraints and publications share.

/// The kind of media stream a participant publishes.
///
/// Ordered so a set of streams can be reported in a stable order; the
/// declaration order below is what that ordering is.
///
/// InterCom: a member can share up to three screens or windows at once. The
/// first is [`ScreenShare`](Self::ScreenShare), its sound
/// [`ScreenShareAudio`](Self::ScreenShareAudio), as before; the second and the
/// third are kinds of their own, told apart by their publications' track names
/// (see [`MediaStreamKind::screen_share_named`]). They come last, so the order
/// of the others is unchanged.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub enum MediaStreamKind {
    Microphone,
    Camera,
    ScreenShare,
    ScreenShareAudio,
    Data,
    /// InterCom: a member's second share, published as `screen:2`.
    ScreenShare2,
    /// InterCom: a member's third share, published as `screen:3`.
    ScreenShare3,
    /// InterCom: the sound of the second share, published as `screen_audio:2`.
    ScreenShareAudio2,
    /// InterCom: the sound of the third share, published as `screen_audio:3`.
    ScreenShareAudio3,
}

impl MediaStreamKind {
    /// InterCom: the most shares of one member that are told apart.
    pub const MAX_SCREEN_SHARES: u8 = 3;

    /// A picture: the camera or a share.
    pub fn is_video(self) -> bool {
        self == Self::Camera || self.is_screen_share()
    }

    /// The picture of a share, whichever its number.
    pub fn is_screen_share(self) -> bool {
        matches!(
            self,
            Self::ScreenShare | Self::ScreenShare2 | Self::ScreenShare3
        )
    }

    /// The sound of a share, whichever its number.
    pub fn is_screen_share_audio(self) -> bool {
        matches!(
            self,
            Self::ScreenShareAudio | Self::ScreenShareAudio2 | Self::ScreenShareAudio3
        )
    }

    /// The number of the share this is the picture or the sound of, 1 to
    /// [`MAX_SCREEN_SHARES`](Self::MAX_SCREEN_SHARES); `None` for the other
    /// kinds.
    pub fn screen_share_number(self) -> Option<u8> {
        match self {
            Self::ScreenShare | Self::ScreenShareAudio => Some(1),
            Self::ScreenShare2 | Self::ScreenShareAudio2 => Some(2),
            Self::ScreenShare3 | Self::ScreenShareAudio3 => Some(3),
            Self::Microphone | Self::Camera | Self::Data => None,
        }
    }

    /// The picture of share `number`, or its sound with `audio`; `None` for a
    /// number that is not 1 to [`MAX_SCREEN_SHARES`](Self::MAX_SCREEN_SHARES).
    pub fn screen_share(number: u8, audio: bool) -> Option<Self> {
        Some(match (number, audio) {
            (1, false) => Self::ScreenShare,
            (2, false) => Self::ScreenShare2,
            (3, false) => Self::ScreenShare3,
            (1, true) => Self::ScreenShareAudio,
            (2, true) => Self::ScreenShareAudio2,
            (3, true) => Self::ScreenShareAudio3,
            _ => return None,
        })
    }

    /// The kind of a published share's picture, or its sound with `audio`,
    /// read from the publication's track name as the desktop reads it
    /// (`shareOfTrackName` in element-call's `sdk/src/utils/shares.ts`):
    /// `screen:<n>`, or `screen_audio:<n>` for the sound, with `n` from 1 to
    /// 99 and no leading zero, is share `n`; any other name, none included, is
    /// the first, as every client named its one share before there were
    /// several. `None` for a share above
    /// [`MAX_SCREEN_SHARES`](Self::MAX_SCREEN_SHARES), which a receiver
    /// ignores: not subscribed, no tile, its sound not played.
    pub fn screen_share_named(track_name: &str, audio: bool) -> Option<Self> {
        let prefix = if audio { "screen_audio:" } else { "screen:" };
        let number = track_name
            .strip_prefix(prefix)
            .and_then(share_number)
            .unwrap_or(1);
        Self::screen_share(number, audio)
    }

    /// The track name a publication of this kind goes out under, which is how
    /// peers tell a further share from the first (the reverse of
    /// [`MediaStreamKind::screen_share_named`]); `None` for the first share
    /// and every other kind, whose names nobody reads.
    pub fn screen_share_track_name(self) -> Option<&'static str> {
        match self {
            Self::ScreenShare2 => Some("screen:2"),
            Self::ScreenShare3 => Some("screen:3"),
            Self::ScreenShareAudio2 => Some("screen_audio:2"),
            Self::ScreenShareAudio3 => Some("screen_audio:3"),
            Self::Microphone
            | Self::Camera
            | Self::ScreenShare
            | Self::ScreenShareAudio
            | Self::Data => None,
        }
    }
}

/// The `n` of `screen:<n>`: one or two digits, the first not 0, as the
/// desktop's `[1-9]\d?`.
fn share_number(digits: &str) -> Option<u8> {
    let bytes = digits.as_bytes();
    let well_formed =
        matches!(bytes.len(), 1 | 2) && bytes.iter().all(u8::is_ascii_digit) && bytes[0] != b'0';
    well_formed.then(|| digits.parse().ok()).flatten()
}

#[cfg(test)]
mod tests {
    use super::MediaStreamKind;
    use super::MediaStreamKind::*;

    #[test]
    fn a_share_whose_name_has_no_number_is_the_first() {
        for name in [
            "",
            "video",
            "screen",
            "screen:",
            "screen:1",
            "screen:0",
            "screen:02",
            "screen:100",
            "screen:2 ",
            "screen:-2",
            "screen:2a",
            "Screen:2",
            "screen_audio:2",
            "screen:\u{0662}",
        ] {
            assert_eq!(
                MediaStreamKind::screen_share_named(name, false),
                Some(ScreenShare),
                "{name:?}"
            );
        }
        for name in [
            "",
            "audio",
            "screen_audio:1",
            "screen_audio:03",
            "screen_audio:3 ",
            "screen:2",
        ] {
            assert_eq!(
                MediaStreamKind::screen_share_named(name, true),
                Some(ScreenShareAudio),
                "{name:?}"
            );
        }
    }

    #[test]
    fn the_second_and_the_third_share_are_named_so() {
        assert_eq!(
            MediaStreamKind::screen_share_named("screen:2", false),
            Some(ScreenShare2)
        );
        assert_eq!(
            MediaStreamKind::screen_share_named("screen:3", false),
            Some(ScreenShare3)
        );
        assert_eq!(
            MediaStreamKind::screen_share_named("screen_audio:2", true),
            Some(ScreenShareAudio2)
        );
        assert_eq!(
            MediaStreamKind::screen_share_named("screen_audio:3", true),
            Some(ScreenShareAudio3)
        );
    }

    #[test]
    fn a_share_above_three_is_ignored() {
        for name in ["screen:4", "screen:12", "screen:99"] {
            assert_eq!(
                MediaStreamKind::screen_share_named(name, false),
                None,
                "{name:?}"
            );
        }
        for name in ["screen_audio:4", "screen_audio:12", "screen_audio:99"] {
            assert_eq!(
                MediaStreamKind::screen_share_named(name, true),
                None,
                "{name:?}"
            );
        }
    }

    #[test]
    fn a_further_share_goes_out_under_the_name_it_is_read_by() {
        for kind in [
            ScreenShare2,
            ScreenShare3,
            ScreenShareAudio2,
            ScreenShareAudio3,
        ] {
            let name = kind
                .screen_share_track_name()
                .expect("a further share is named");
            assert_eq!(
                MediaStreamKind::screen_share_named(name, kind.is_screen_share_audio()),
                Some(kind)
            );
        }
        for kind in [Microphone, Camera, ScreenShare, ScreenShareAudio, Data] {
            assert_eq!(kind.screen_share_track_name(), None, "{kind:?}");
        }
    }

    #[test]
    fn a_share_number_names_a_picture_and_its_sound() {
        for number in 1..=MediaStreamKind::MAX_SCREEN_SHARES {
            let picture = MediaStreamKind::screen_share(number, false).expect("a share");
            let sound = MediaStreamKind::screen_share(number, true).expect("its sound");
            assert!(picture.is_screen_share() && picture.is_video());
            assert!(!picture.is_screen_share_audio());
            assert!(sound.is_screen_share_audio());
            assert!(!sound.is_screen_share() && !sound.is_video());
            assert_eq!(picture.screen_share_number(), Some(number));
            assert_eq!(sound.screen_share_number(), Some(number));
        }
        assert_eq!(MediaStreamKind::screen_share(0, false), None);
        assert_eq!(MediaStreamKind::screen_share(4, true), None);
        for kind in [Microphone, Camera, Data] {
            assert_eq!(kind.screen_share_number(), None, "{kind:?}");
            assert!(!kind.is_screen_share() && !kind.is_screen_share_audio());
        }
        assert!(Camera.is_video());
        assert!(!Microphone.is_video() && !Data.is_video());
    }

    #[test]
    fn the_kinds_before_the_further_shares_keep_their_order() {
        let mut kinds = vec![
            ScreenShareAudio3,
            Data,
            ScreenShare2,
            Camera,
            ScreenShareAudio,
            Microphone,
            ScreenShare3,
            ScreenShare,
            ScreenShareAudio2,
        ];
        kinds.sort();
        assert_eq!(
            kinds,
            [
                Microphone,
                Camera,
                ScreenShare,
                ScreenShareAudio,
                Data,
                ScreenShare2,
                ScreenShare3,
                ScreenShareAudio2,
                ScreenShareAudio3,
            ]
        );
    }
}
