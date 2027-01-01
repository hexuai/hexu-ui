//! Agent stream runs, individual events and timeline responses.

use super::TurbopaseoClientSession;
use crate::protocol::{AgentPermissionRequest, TimelineCursor, TimelineEntryPayload};
use crate::turbopaseo::bytes::ByteReader;
use crate::turbopaseo::fields::{read_agent_metrics, read_timeline_item};
use crate::turbopaseo::messages::{TpInboundMessage, TpStreamEvent};
use crate::turbopaseo::tpv::read_tpv;
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;

impl TurbopaseoClientSession {
    #[inline(always)]
    pub(super) fn read_agent_stream_run(
        &mut self,
        r: &mut ByteReader<'_>,
    ) -> Result<TpInboundMessage, &'static str> {
        let sf = r.u8()?;
        let kind = sf & 3;
        if sf & (1 << 2) != 0 {
            self.last_stream_agent_id = self.read_agent_ref_arc(r)?;
        }
        if sf & (1 << 3) != 0 {
            self.last_stream_epoch = self.rx_intern.read_arc(r)?;
        }
        let mut seq_end = if sf & (1 << 4) != 0 {
            let seq_plus_one = r.varuint()?;
            if seq_plus_one == 0 {
                self.last_stream_has_seq = false;
                self.last_stream_seq = 0;
                0
            } else {
                self.last_stream_has_seq = true;
                seq_plus_one - 1
            }
        } else if self.last_stream_has_seq {
            self.last_stream_seq.saturating_add(1)
        } else {
            0
        };
        if sf & (1 << 5) != 0 {
            let span = r.varuint()?;
            seq_end = seq_end.saturating_add(span);
        }
        if self.last_stream_has_seq {
            self.last_stream_seq = seq_end;
        }
        if sf & (1 << 6) != 0 {
            self.last_stream_ts = self.rx_ts.read_tp(r, &mut self.rx_intern)?;
        }
        let mut client_message_id = None;
        let mut turn_metrics = Vec::new();
        if sf & (1 << 7) != 0 {
            let ext = r.u8()?;
            if ext & 1 != 0 {
                self.last_stream_msg_id = self.rx_intern.read_arc(r)?;
            }
            if ext & 2 != 0 {
                client_message_id = Some(self.rx_intern.read_str(r)?);
            }
            if ext & 4 != 0 {
                turn_metrics = read_agent_metrics(r, &mut self.rx_intern)?;
            }
        }
        let text = r.raw_str()?;
        let message_id = if self.last_stream_msg_id.is_empty() {
            None
        } else {
            Some(Arc::clone(&self.last_stream_msg_id))
        };
        Ok(TpInboundMessage::AgentStreamText {
            agent_id: Arc::clone(&self.last_stream_agent_id),
            timestamp: self.last_stream_ts.clone(),
            epoch: Arc::clone(&self.last_stream_epoch),
            seq: self.last_stream_has_seq.then_some(self.last_stream_seq),
            kind,
            message_id,
            client_message_id,
            text,
            turn_metrics,
        })
    }

    #[inline(always)]
    pub(super) fn read_agent_stream_text(
        &mut self,
        r: &mut ByteReader<'_>,
    ) -> Result<TpInboundMessage, &'static str> {
        let sf = r.u8()?;
        let kind = sf & 3;
        if sf & (1 << 2) != 0 {
            self.last_stream_agent_id = self.rx_intern.read_arc(r)?;
        }
        if sf & (1 << 3) != 0 {
            self.last_stream_epoch = self.rx_intern.read_arc(r)?;
        }
        if sf & (1 << 4) != 0 {
            let seq_plus_one = r.varuint()?;
            if seq_plus_one == 0 {
                self.last_stream_has_seq = false;
                self.last_stream_seq = 0;
            } else {
                self.last_stream_has_seq = true;
                self.last_stream_seq = seq_plus_one - 1;
            }
        } else if self.last_stream_has_seq {
            self.last_stream_seq = self.last_stream_seq.saturating_add(1);
        }
        if sf & (1 << 5) != 0 {
            self.last_stream_ts = self.rx_ts.read_tp(r, &mut self.rx_intern)?;
        }
        if sf & (1 << 6) != 0 {
            self.last_stream_msg_id = self.rx_intern.read_arc(r)?;
        }
        let client_message_id = if sf & (1 << 7) != 0 {
            Some(self.rx_intern.read_str(r)?)
        } else {
            None
        };
        let text = r.raw_str()?;
        let message_id = if self.last_stream_msg_id.is_empty() {
            None
        } else {
            Some(Arc::clone(&self.last_stream_msg_id))
        };
        Ok(TpInboundMessage::AgentStreamText {
            agent_id: Arc::clone(&self.last_stream_agent_id),
            timestamp: self.last_stream_ts.clone(),
            epoch: Arc::clone(&self.last_stream_epoch),
            seq: self.last_stream_has_seq.then_some(self.last_stream_seq),
            kind,
            message_id,
            client_message_id,
            text,
            turn_metrics: Vec::new(),
        })
    }

    pub(super) fn read_agent_stream_item(
        &mut self,
        r: &mut ByteReader<'_>,
    ) -> Result<TpInboundMessage, &'static str> {
        let flags = r.u8()?;
        let ev_kind = (flags >> 4) & 3;
        if flags & 1 != 0 {
            self.last_stream_agent_id = self.rx_intern.read_arc(r)?;
        }
        if flags & 2 != 0 {
            self.last_stream_epoch = self.rx_intern.read_arc(r)?;
        }
        let cursor = if flags & 4 != 0 {
            let seq = r.varuint()?;
            self.last_stream_seq = seq;
            self.last_stream_has_seq = true;
            Some(TimelineCursor { epoch: self.last_stream_epoch.as_ref().to_owned(), seq })
        } else {
            None
        };
        if flags & 8 != 0 {
            self.last_stream_ts = self.rx_ts.read_tp(r, &mut self.rx_intern)?;
        }
        let mut turn_metrics = Vec::new();
        let event = match ev_kind {
            0 => {
                let item = read_timeline_item(r, &mut self.rx_intern)?;
                if flags & 64 != 0 {
                    turn_metrics = read_agent_metrics(r, &mut self.rx_intern)?;
                }
                TpStreamEvent::Timeline(item)
            }
            1 => {
                let v = read_tpv(r, &mut self.rx_intern, 0)?;
                match AgentPermissionRequest::deserialize(v) {
                    Ok(req) => TpStreamEvent::PermissionRequested(req),
                    Err(_) => TpStreamEvent::Other(Value::Null),
                }
            }
            2 => TpStreamEvent::PermissionResolved(self.rx_intern.read_str(r)?),
            _ => TpStreamEvent::Other(read_tpv(r, &mut self.rx_intern, 0)?),
        };
        Ok(TpInboundMessage::AgentStream {
            agent_id: self.last_stream_agent_id.as_ref().to_owned(),
            timestamp: self.last_stream_ts.to_iso_string(),
            cursor,
            event: Box::new(event),
            turn_metrics,
        })
    }

    pub(super) fn read_fetch_timeline_resp(
        &mut self,
        r: &mut ByteReader<'_>,
    ) -> Result<TpInboundMessage, &'static str> {
        let flags = r.u8()?;
        let flags2 = r.u8()?;
        let agent_id = self.rx_intern.read_str(r)?;
        let request_id = if flags & (1 << 0) != 0 { Some(self.rx_req_id.read_str(r)?) } else { None };
        let error = if flags & (1 << 4) != 0 { Some(r.raw_str()?) } else { None };
        let start = if flags & (1 << 5) != 0 {
            Some(TimelineCursor { epoch: self.rx_intern.read_str(r)?, seq: r.varuint()? })
        } else {
            None
        };
        let end = if flags & (1 << 6) != 0 {
            Some(TimelineCursor { epoch: self.rx_intern.read_str(r)?, seq: r.varuint()? })
        } else {
            None
        };
        let default_provider = if flags & (1 << 7) != 0 {
            self.rx_intern.read_str(r)?
        } else {
            String::new()
        };
        let window_max_seq = if flags2 & 8 != 0 { Some(r.varuint()?) } else { None };
        let count = r.varuint()? as usize;
        let mut entries = Vec::with_capacity(count.min(4096));
        let mut prev_seq_end: u64 = 0;
        for _ in 0..count {
            let ef = r.u8()?;
            let provider = if ef & (1 << 0) != 0 {
                self.rx_intern.read_str(r)?
            } else {
                default_provider.clone()
            };
            let turn_id = if ef & (1 << 1) != 0 { Some(self.rx_intern.read_str(r)?) } else { None };
            let seq_start = if ef & (1 << 2) != 0 {
                prev_seq_end.saturating_add(1)
            } else {
                r.varuint()?
            };
            let seq_end = if ef & (1 << 3) != 0 { seq_start } else { r.varuint()? };
            let timestamp = if ef & (1 << 4) != 0 {
                entries.last().map(|e: &TimelineEntryPayload| e.timestamp.clone()).unwrap_or_default()
            } else {
                self.rx_ts.read(r, &mut self.rx_intern)?
            };
            prev_seq_end = seq_end;
            let item = read_timeline_item(r, &mut self.rx_intern)?;
            let turn_metrics = if ef & (1 << 5) != 0 {
                read_agent_metrics(r, &mut self.rx_intern)?
            } else {
                Vec::new()
            };
            entries.push(TimelineEntryPayload {
                provider,
                item,
                turn_id,
                timestamp,
                seq_start,
                seq_end,
                turn_metrics,
            });
        }
        Ok(TpInboundMessage::FetchTimelineResponse {
            request_id,
            agent_id,
            is_before: (flags2 & 3) == 1 || (flags & (1 << 1) != 0),
            is_after: (flags2 & 3) == 2,
            reset: flags & (1 << 2) != 0,
            has_older: flags & (1 << 3) != 0,
            has_newer: flags2 & 4 != 0,
            window_max_seq,
            error,
            start,
            end,
            entries,
        })
    }
}
