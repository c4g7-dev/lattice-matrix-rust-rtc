// Copyright 2025 LiveKit, Inc.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use std::{
    fmt::{Debug, Display},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

use libwebrtc::{
    native::packet_trailer::{
        self, PacketTrailerHandler, PublishTimingObserver as RtcPublishTimingObserver,
    },
    prelude::*,
    stats::RtcStats,
};
use livekit_protocol as proto;
use parking_lot::Mutex;
use tokio::sync::broadcast;
use tokio_stream::{wrappers::BroadcastStream, Stream};

use super::TrackInner;
use crate::{prelude::*, rtc_engine::lk_runtime::LkRuntime};

pub use libwebrtc::native::packet_trailer::{PublishTimingEvent, PublishTimingStage};

const PUBLISH_TIMING_BUFFER: usize = 256;

/// A simulcast layer currently configured on a local video publisher.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishingLayer {
    /// RTP stream identifier for this simulcast layer.
    pub rid: String,
    /// Video quality represented by this simulcast layer.
    pub quality: PublishingLayerQuality,
    /// Whether this simulcast layer is currently being published.
    pub active: bool,
}

/// Video quality for a publishing layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublishingLayerQuality {
    /// Low video quality.
    Low,
    /// Medium video quality.
    Medium,
    /// High video quality.
    High,
    /// The layer is disabled and not being encoded/sent.
    ///
    /// Mirrors `VideoQuality::OFF` from the LiveKit protocol. In practice this
    /// is not emitted by [`LocalVideoTrack::publishing_layers`] (a disabled
    /// layer is instead reflected by [`PublishingLayer::active`] being
    /// `false`); it exists to fully model the protocol enum and for conversions
    /// to/from it.
    Off,
}

impl From<proto::VideoQuality> for PublishingLayerQuality {
    fn from(quality: proto::VideoQuality) -> Self {
        match quality {
            proto::VideoQuality::Low => Self::Low,
            proto::VideoQuality::Medium => Self::Medium,
            proto::VideoQuality::High => Self::High,
            proto::VideoQuality::Off => Self::Off,
        }
    }
}

impl From<PublishingLayerQuality> for proto::VideoQuality {
    fn from(quality: PublishingLayerQuality) -> Self {
        match quality {
            PublishingLayerQuality::Low => Self::Low,
            PublishingLayerQuality::Medium => Self::Medium,
            PublishingLayerQuality::High => Self::High,
            PublishingLayerQuality::Off => Self::Off,
        }
    }
}

impl Display for PublishingLayerQuality {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Low => write!(f, "low"),
            Self::Medium => write!(f, "medium"),
            Self::High => write!(f, "high"),
            Self::Off => write!(f, "off"),
        }
    }
}

#[derive(Clone)]
pub struct LocalVideoTrack {
    inner: Arc<TrackInner>,
    source: RtcVideoSource,
    packet_trailer_handler: Arc<Mutex<Option<PacketTrailerHandler>>>,
    publish_timing_tx: Arc<Mutex<Option<broadcast::Sender<PublishTimingEvent>>>>,
    /// Last qualities requested by dynacast, re-applied after renegotiation.
    subscribed_qualities: Arc<Mutex<Option<Vec<proto::SubscribedQuality>>>>,
    /// InterCom: the caps on the top layer set while published, re-applied after renegotiation.
    top_layer_limits: Arc<Mutex<TopLayerLimits>>,
}

/// InterCom: caps on the top layer of a published video track's encoder, see
/// [`LocalVideoTrack::set_top_layer_limits`]. A field left `None` is left as it is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TopLayerLimits {
    /// The most the layer is sent at, in bit/s.
    pub max_bitrate: Option<u64>,
    /// The most frames a second the layer is encoded at.
    pub max_framerate: Option<f64>,
}

impl Debug for LocalVideoTrack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalVideoTrack")
            .field("sid", &self.sid())
            .field("name", &self.name())
            .field("source", &self.source())
            .finish()
    }
}

/// A stream of native local video publish-pipeline timing events.
pub struct PublishTimingEventStream {
    inner: BroadcastStream<PublishTimingEvent>,
}

impl Stream for PublishTimingEventStream {
    type Item = PublishTimingEvent;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        loop {
            match Pin::new(&mut this.inner).poll_next(cx) {
                Poll::Ready(Some(Ok(event))) => return Poll::Ready(Some(event)),
                Poll::Ready(Some(Err(_))) => continue,
                Poll::Ready(None) => return Poll::Ready(None),
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

impl LocalVideoTrack {
    pub fn new(name: String, rtc_track: RtcVideoTrack, source: RtcVideoSource) -> Self {
        Self {
            inner: Arc::new(super::new_inner(
                "TR_unknown".to_owned().try_into().unwrap(),
                name,
                TrackKind::Video,
                MediaStreamTrack::Video(rtc_track),
            )),
            source,
            packet_trailer_handler: Arc::new(Mutex::new(None)),
            publish_timing_tx: Arc::new(Mutex::new(None)),
            subscribed_qualities: Arc::new(Mutex::new(None)),
            top_layer_limits: Arc::new(Mutex::new(TopLayerLimits::default())),
        }
    }

    pub fn create_video_track(name: &str, source: RtcVideoSource) -> LocalVideoTrack {
        let rtc_track = match source.clone() {
            #[cfg(not(target_arch = "wasm32"))]
            RtcVideoSource::Native(native_source) => {
                use libwebrtc::peer_connection_factory::native::PeerConnectionFactoryExt;
                LkRuntime::instance()
                    .pc_factory()
                    .create_video_track(&libwebrtc::native::create_random_uuid(), native_source)
            }
            _ => panic!("unsupported video source"),
        };

        Self::new(name.to_string(), rtc_track, source)
    }

    pub fn sid(&self) -> TrackSid {
        self.inner.info.read().sid.clone()
    }

    pub fn name(&self) -> String {
        self.inner.info.read().name.clone()
    }

    pub fn kind(&self) -> TrackKind {
        self.inner.info.read().kind
    }

    pub fn source(&self) -> TrackSource {
        self.inner.info.read().source
    }

    pub fn stream_state(&self) -> StreamState {
        self.inner.info.read().stream_state
    }

    pub fn is_enabled(&self) -> bool {
        self.inner.rtc_track.enabled()
    }

    pub fn enable(&self) {
        self.inner.rtc_track.set_enabled(true);
    }

    pub fn disable(&self) {
        self.inner.rtc_track.set_enabled(false);
    }

    pub fn is_muted(&self) -> bool {
        self.inner.info.read().muted
    }

    pub fn mute(&self) {
        super::set_muted(&self.inner, &Track::LocalVideo(self.clone()), true);
    }

    pub fn unmute(&self) {
        super::set_muted(&self.inner, &Track::LocalVideo(self.clone()), false);
    }

    pub fn rtc_track(&self) -> RtcVideoTrack {
        if let MediaStreamTrack::Video(video) = self.inner.rtc_track.clone() {
            return video;
        }
        unreachable!();
    }

    pub fn is_remote(&self) -> bool {
        false
    }

    pub fn rtc_source(&self) -> RtcVideoSource {
        self.source.clone()
    }

    /// Returns a stream of native local video publish-pipeline timing events.
    ///
    /// Multiple concurrent subscriptions are supported; each call returns an
    /// independent stream that begins with the next event observed after this
    /// call. Slow consumers will silently drop intermediate events when the
    /// internal buffer fills.
    ///
    /// The underlying transformer is allocated lazily on first call. If invoked
    /// before the track is published, instrumentation is enabled at publish time.
    pub fn publish_timing_events(&self) -> PublishTimingEventStream {
        let tx = {
            let mut publish_timing_tx = self.publish_timing_tx.lock();
            if let Some(tx) = publish_timing_tx.as_ref() {
                tx.clone()
            } else {
                let (tx, _) = broadcast::channel(PUBLISH_TIMING_BUFFER);
                *publish_timing_tx = Some(tx.clone());
                tx
            }
        };

        let handler = self.ensure_publish_timing_handler();
        if let Some(handler) = handler {
            self.apply_publish_timing_observer(&handler);
        }

        PublishTimingEventStream { inner: BroadcastStream::new(tx.subscribe()) }
    }

    /// Returns the packet trailer handler associated with this track, if any.
    /// When present on the sender side, callers can store per-frame user
    /// timestamps which will be embedded into encoded frames.
    pub(crate) fn packet_trailer_handler(&self) -> Option<PacketTrailerHandler> {
        self.packet_trailer_handler.lock().clone()
    }

    pub(crate) fn has_publish_timing_subscribers(&self) -> bool {
        self.publish_timing_tx.lock().is_some()
    }

    /// Internal: set the packet trailer handler used for this track.
    pub(crate) fn set_packet_trailer_handler(&self, handler: PacketTrailerHandler) {
        self.apply_publish_timing_observer(&handler);
        *self.packet_trailer_handler.lock() = Some(handler);
    }

    fn ensure_publish_timing_handler(&self) -> Option<PacketTrailerHandler> {
        if let Some(handler) = self.packet_trailer_handler.lock().clone() {
            return Some(handler);
        }

        let transceiver = self.transceiver()?;
        let handler = packet_trailer::create_sender_handler(
            LkRuntime::instance().pc_factory(),
            &transceiver.sender(),
        );
        handler.set_enabled(false);
        self.set_packet_trailer_handler(handler.clone());

        #[cfg(not(target_arch = "wasm32"))]
        if let RtcVideoSource::Native(ref native_source) = self.rtc_source() {
            native_source.set_packet_trailer_handler(handler.clone());
        }

        Some(handler)
    }

    fn apply_publish_timing_observer(&self, handler: &PacketTrailerHandler) {
        let tx = self.publish_timing_tx.lock().clone();
        let observer = tx.map(|tx| {
            Arc::new(move |event: PublishTimingEvent| {
                let _ = tx.send(event);
            }) as RtcPublishTimingObserver
        });
        handler.set_publish_timing_observer(observer);
    }

    pub async fn get_stats(&self) -> RoomResult<Vec<RtcStats>> {
        super::local_track::get_stats(&self.inner).await
    }

    pub(crate) fn on_muted(&self, f: impl Fn(Track) + Send + 'static) {
        self.inner.events.lock().muted.replace(Box::new(f));
    }

    pub(crate) fn on_unmuted(&self, f: impl Fn(Track) + Send + 'static) {
        self.inner.events.lock().unmuted.replace(Box::new(f));
    }

    pub(crate) fn transceiver(&self) -> Option<RtpTransceiver> {
        self.inner.info.read().transceiver.clone()
    }

    pub(crate) fn set_transceiver(&self, transceiver: Option<RtpTransceiver>) {
        // clear subscribed qualities on unpublish
        if transceiver.is_none() {
            *self.subscribed_qualities.lock() = None;
        }
        self.inner.info.write().transceiver = transceiver;
    }

    pub(crate) fn update_info(&self, info: proto::TrackInfo) {
        super::update_info(&self.inner, &Track::LocalVideo(self.clone()), info);
    }

    /// Returns a snapshot of each simulcast layer's RID, quality, and active state.
    /// Useful for diagnostics / HUD display.
    /// Returns an empty vec if no transceiver is set, or if the sender has no encodings yet.
    pub fn publishing_layers(&self) -> Vec<PublishingLayer> {
        let Some(transceiver) = self.transceiver() else {
            log::debug!("dynacast: no transceiver, returning empty layers");
            return Vec::new();
        };
        let params = transceiver.sender().parameters();
        params
            .encodings
            .iter()
            .map(|e| {
                let quality = crate::options::video_quality_for_rid_or_default(&e.rid);
                PublishingLayer { rid: e.rid.clone(), quality: quality.into(), active: e.active }
            })
            .collect()
    }

    /// Toggle simulcast encoding layers on/off based on subscriber demand.
    /// Used by dynacast: the SFU tells us which quality levels are needed,
    /// and we set `encoding.active` accordingly on the RTP sender.
    pub(crate) fn set_publishing_layers(
        &self,
        qualities: &[proto::SubscribedQuality],
    ) -> RoomResult<()> {
        merge_qualities(self.subscribed_qualities.lock().get_or_insert_with(Vec::new), qualities);
        self.apply_publishing_layers(qualities)
    }

    /// Re-applies the last dynacast qualities, since renegotiation re-enables paused layers.
    pub(crate) fn refresh_publishing_layers(&self) -> RoomResult<()> {
        let Some(qualities) = self.subscribed_qualities.lock().clone() else {
            // InterCom: the top layer's caps all the same.
            return self.apply_top_layer_limits().map(|_| ());
        };
        self.apply_publishing_layers(&qualities)
    }

    /// InterCom: caps the top layer of this track's encoder (a single-layer track's one encoding) at
    /// `limits` while it is published, without renegotiating: whoever receives it goes on receiving it,
    /// at the new rate from the next frames. A field left `None` keeps what was set before, or what
    /// the track was published with. Held, and applied again whenever dynacast re-applies the sender's
    /// layers after a renegotiation. Returns whether a sender took them: before the track is published,
    /// or once it is gone, they are only held.
    pub fn set_top_layer_limits(&self, limits: TopLayerLimits) -> RoomResult<bool> {
        {
            let mut held = self.top_layer_limits.lock();
            held.max_bitrate = limits.max_bitrate.or(held.max_bitrate);
            held.max_framerate = limits.max_framerate.or(held.max_framerate);
        }
        self.apply_top_layer_limits()
    }

    /// InterCom: the held caps onto the sender's top layer, where they differ from it.
    fn apply_top_layer_limits(&self) -> RoomResult<bool> {
        let Some(transceiver) = self.transceiver() else {
            return Ok(false);
        };
        let sender = transceiver.sender();
        let mut params = sender.parameters();
        if params.encodings.is_empty() {
            return Ok(false);
        }
        let limits = *self.top_layer_limits.lock();
        if cap_top_layer(&mut params.encodings, limits) {
            sender.set_parameters(params).map_err(|e| {
                RoomError::Internal(format!("failed to set sender parameters: {}", e))
            })?;
            log::debug!("top layer capped at {:?}", limits);
        }
        Ok(true)
    }

    fn apply_publishing_layers(&self, qualities: &[proto::SubscribedQuality]) -> RoomResult<()> {
        let transceiver = self.transceiver().ok_or_else(|| {
            RoomError::Internal("cannot set publishing layers: no transceiver".into())
        })?;

        let sender = transceiver.sender();
        let mut params = sender.parameters();

        if params.encodings.is_empty() {
            log::debug!("dynacast: no sender encodings available, ignoring quality update");
            return Ok(());
        }

        let mut changed = false;
        for encoding in &mut params.encodings {
            // The SFU addresses layers by spatial index (0 = Low), so a
            // single rid-less encoding is addressed as Low, not High.
            let rid = if encoding.rid.is_empty() { "q" } else { encoding.rid.as_str() };
            let quality = crate::options::video_quality_for_rid_or_default(rid);

            // A quality missing from the update is left untouched.
            let Some(subscribed) = qualities.iter().find(|q| q.quality == quality as i32) else {
                continue;
            };

            if encoding.active != subscribed.enabled {
                changed = true;
                encoding.active = subscribed.enabled;
            }
        }
        // InterCom: the top layer's caps survive the renegotiation as the layers do.
        changed |= cap_top_layer(&mut params.encodings, *self.top_layer_limits.lock());

        let layers: Vec<String> = params
            .encodings
            .iter()
            .map(|e| {
                let quality = crate::options::video_quality_for_rid_or_default(&e.rid);
                let state = if e.active { "ON" } else { "off" };
                format!("{}({:?})={}", e.rid, quality, state)
            })
            .collect();

        if changed {
            sender.set_parameters(params).map_err(|e| {
                RoomError::Internal(format!("failed to set sender parameters: {}", e))
            })?;
            log::debug!("dynacast: layers changed -> [{}]", layers.join(", "));
        } else {
            log::debug!("dynacast: layers unchanged [{}]", layers.join(", "));
        }

        Ok(())
    }

    /// Applies publishing-layer quality state for end-to-end tests.
    #[doc(hidden)]
    #[cfg(feature = "__lk-e2e-test")]
    pub fn set_publishing_layers_for_test(
        &self,
        qualities: &[(PublishingLayerQuality, bool)],
    ) -> RoomResult<()> {
        let qualities: Vec<proto::SubscribedQuality> = qualities
            .iter()
            .map(|(quality, enabled)| proto::SubscribedQuality {
                quality: proto::VideoQuality::from(*quality) as i32,
                enabled: *enabled,
            })
            .collect();
        self.set_publishing_layers(&qualities)
    }
}

/// InterCom: sets `limits` on the top layer of `encodings`, the one sent at full size (the least
/// scaled down, the first of several so scaled), where they differ from it; returns whether anything
/// changed. livekit lists the layers from the top down, a browser from the bottom up: the scale says
/// which is which either way.
fn cap_top_layer(encodings: &mut [RtpEncodingParameters], limits: TopLayerLimits) -> bool {
    let scale = |encoding: &RtpEncodingParameters| encoding.scale_resolution_down_by.unwrap_or(1.0);
    let Some(top) =
        encodings.iter_mut().reduce(|top, next| if scale(next) < scale(top) { next } else { top })
    else {
        return false;
    };
    let mut changed = false;
    if let Some(bitrate) = limits.max_bitrate {
        if top.max_bitrate != Some(bitrate) {
            top.max_bitrate = Some(bitrate);
            changed = true;
        }
    }
    if let Some(framerate) = limits.max_framerate {
        if top.max_framerate != Some(framerate) {
            top.max_framerate = Some(framerate);
            changed = true;
        }
    }
    changed
}

/// Merges `update` into `cached` by quality, leaving qualities missing from an update untouched.
fn merge_qualities(
    cached: &mut Vec<proto::SubscribedQuality>,
    update: &[proto::SubscribedQuality],
) {
    for quality in update {
        match cached.iter_mut().find(|q| q.quality == quality.quality) {
            Some(existing) => existing.enabled = quality.enabled,
            None => cached.push(*quality),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quality(quality: proto::VideoQuality, enabled: bool) -> proto::SubscribedQuality {
        proto::SubscribedQuality { quality: quality as i32, enabled }
    }

    fn layer(rid: &str, scale: f64, max_bitrate: u64) -> RtpEncodingParameters {
        RtpEncodingParameters {
            rid: rid.to_owned(),
            scale_resolution_down_by: Some(scale),
            max_bitrate: Some(max_bitrate),
            max_framerate: Some(30.0),
            ..Default::default()
        }
    }

    #[test]
    fn intercom_caps_the_top_layer_only() {
        // As livekit lists them, top down.
        let mut encodings =
            vec![layer("f", 1.0, 3_000_000), layer("h", 2.0, 500_000), layer("q", 4.0, 150_000)];
        let limits = TopLayerLimits { max_bitrate: Some(2_000_000), max_framerate: None };
        assert!(cap_top_layer(&mut encodings, limits));
        assert_eq!(encodings[0].max_bitrate, Some(2_000_000));
        assert_eq!(encodings[0].max_framerate, Some(30.0));
        assert_eq!(encodings[1].max_bitrate, Some(500_000));
        assert_eq!(encodings[2].max_bitrate, Some(150_000));
        // Again: nothing to change.
        assert!(!cap_top_layer(&mut encodings, limits));
        // A browser's order, bottom up.
        let mut encodings = vec![layer("q", 4.0, 150_000), layer("f", 1.0, 3_000_000)];
        assert!(cap_top_layer(
            &mut encodings,
            TopLayerLimits { max_bitrate: None, max_framerate: Some(60.0) }
        ));
        assert_eq!(encodings[1].max_framerate, Some(60.0));
        assert_eq!(encodings[0].max_framerate, Some(30.0));
    }

    #[test]
    fn intercom_caps_a_single_layer_and_ignores_none() {
        let mut encodings =
            vec![RtpEncodingParameters { rid: "q".to_owned(), ..Default::default() }];
        assert!(!cap_top_layer(&mut encodings, TopLayerLimits::default()));
        assert!(cap_top_layer(
            &mut encodings,
            TopLayerLimits { max_bitrate: Some(8_000_000), max_framerate: Some(15.0) }
        ));
        assert_eq!(encodings[0].max_bitrate, Some(8_000_000));
        assert_eq!(encodings[0].max_framerate, Some(15.0));
        assert!(!cap_top_layer(
            &mut [],
            TopLayerLimits { max_bitrate: Some(1), max_framerate: None }
        ));
    }

    #[test]
    fn merge_qualities_keeps_earlier_layers() {
        let mut cached = Vec::new();
        merge_qualities(&mut cached, &[quality(proto::VideoQuality::Medium, false)]);
        merge_qualities(&mut cached, &[quality(proto::VideoQuality::High, false)]);
        merge_qualities(&mut cached, &[quality(proto::VideoQuality::Medium, true)]);
        assert_eq!(
            cached,
            [quality(proto::VideoQuality::Medium, true), quality(proto::VideoQuality::High, false)]
        );
    }
}
