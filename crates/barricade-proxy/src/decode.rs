//! Shared passive RakNet stream decoding over `.barricadecap` captures.

use std::path::Path;
use std::time::{Duration, Instant};

use barricade_core::PacketDirection;
use barricade_raknet::{
    DecodedDatagram, PassiveDecoderStats, PassiveRakNetDecoder, RakNetConfig, RakNetError,
};

use crate::capture::{CaptureHeader, CaptureReader, CaptureRecord, PortTag, ProxyError};

/// Four-way passive RakNet decoder partitioned by port tag (`Primary`/`Aux`) and traffic direction.
pub(crate) struct DirectionDecoders {
    pri_c2s: PassiveRakNetDecoder,
    pri_s2c: PassiveRakNetDecoder,
    aux_c2s: PassiveRakNetDecoder,
    aux_s2c: PassiveRakNetDecoder,
}

impl DirectionDecoders {
    pub(crate) fn new(max_split_packet_bytes: usize) -> Self {
        Self {
            pri_c2s: PassiveRakNetDecoder::new(max_split_packet_bytes),
            pri_s2c: PassiveRakNetDecoder::new(max_split_packet_bytes),
            aux_c2s: PassiveRakNetDecoder::new(max_split_packet_bytes),
            aux_s2c: PassiveRakNetDecoder::new(max_split_packet_bytes),
        }
    }

    pub(crate) fn get_mut(
        &mut self,
        port: PortTag,
        dir: PacketDirection,
    ) -> &mut PassiveRakNetDecoder {
        match (port, dir) {
            (PortTag::Primary, PacketDirection::ClientToServer) => &mut self.pri_c2s,
            (PortTag::Primary, PacketDirection::ServerToClient) => &mut self.pri_s2c,
            (PortTag::Aux, PacketDirection::ClientToServer) => &mut self.aux_c2s,
            (PortTag::Aux, PacketDirection::ServerToClient) => &mut self.aux_s2c,
        }
    }

    pub(crate) fn aggregate_stats(&self) -> PassiveDecoderStats {
        let mut total = PassiveDecoderStats::default();
        for s in [
            self.pri_c2s.stats(),
            self.pri_s2c.stats(),
            self.aux_c2s.stats(),
            self.aux_s2c.stats(),
        ] {
            total.datagrams_decoded = total.datagrams_decoded.saturating_add(s.datagrams_decoded);
            total.decode_errors = total.decode_errors.saturating_add(s.decode_errors);
            total.ack_datagrams = total.ack_datagrams.saturating_add(s.ack_datagrams);
            total.nack_datagrams = total.nack_datagrams.saturating_add(s.nack_datagrams);
            total.unknown_datagrams = total.unknown_datagrams.saturating_add(s.unknown_datagrams);
            total.split.fragments_received = total
                .split
                .fragments_received
                .saturating_add(s.split.fragments_received);
            total.split.packets_reassembled = total
                .split
                .packets_reassembled
                .saturating_add(s.split.packets_reassembled);
            total.split.duplicates_ignored = total
                .split
                .duplicates_ignored
                .saturating_add(s.split.duplicates_ignored);
            total.split.expired = total.split.expired.saturating_add(s.split.expired);
            total.split.evicted = total.split.evicted.saturating_add(s.split.evicted);
            total.split.in_flight = total.split.in_flight.saturating_add(s.split.in_flight);
        }
        total
    }
}

/// One `.barricadecap` record paired with its passive RakNet decode result.
pub(crate) struct DecodedCaptureRecord {
    pub record: CaptureRecord,
    pub decoded: Result<DecodedDatagram, RakNetError>,
}

/// Streaming `.barricadecap` reader that passively decodes each datagram via `DirectionDecoders`.
pub(crate) struct CaptureDecoder {
    reader: CaptureReader,
    decoders: DirectionDecoders,
    base_instant: Instant,
}

impl CaptureDecoder {
    pub(crate) fn open(path: &Path) -> Result<Self, ProxyError> {
        let reader = CaptureReader::open(path)?;
        let max_split = RakNetConfig::default().max_split_packet_bytes;
        Ok(Self {
            reader,
            decoders: DirectionDecoders::new(max_split),
            base_instant: Instant::now(),
        })
    }

    pub(crate) fn header(&self) -> CaptureHeader {
        *self.reader.header()
    }

    pub(crate) fn next_record(&mut self) -> Result<Option<DecodedCaptureRecord>, ProxyError> {
        let Some(record) = self.reader.next_record()? else {
            return Ok(None);
        };
        let logical_now = self.base_instant + Duration::from_micros(record.delta_us);
        let decoded = self
            .decoders
            .get_mut(record.port_tag, record.direction)
            .decode_at(&record.payload, logical_now);
        Ok(Some(DecodedCaptureRecord { record, decoded }))
    }

    pub(crate) fn stats(&self) -> PassiveDecoderStats {
        self.decoders.aggregate_stats()
    }
}
