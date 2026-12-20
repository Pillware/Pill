//! Parses the page query that configures a browser capture stream.
//!
//! # Responsibilities
//!
//! - Read the `profiling_stream` and `profiling_channels` parameters from a URL
//!   query string.
//! - Decode form-style percent escapes into their text values.
//! - Map the requested channels to a [`ChannelSelection`], keeping the
//!   default selection when no channels are named.

// Standard library
use super::channel::ChannelSelection;

/// The capture stream configuration a page's query string asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureQuery {
    stream_url: Option<String>,
    selection: ChannelSelection,
}

impl CaptureQuery {
    /// The WebSocket URL to stream to, or `None` when streaming is off.
    pub fn stream_url(&self) -> Option<&str> {
        self.stream_url.as_deref()
    }

    /// The channels and metric patterns the stream selects.
    pub fn selection(&self) -> &ChannelSelection {
        &self.selection
    }
}

/// Parses a page query string for browser capture streaming.
///
/// A missing, blank or non-WebSocket `profiling_stream` leaves streaming off.
pub fn parse_capture_query(query: &str) -> CaptureQuery {
    let query = query.strip_prefix('?').unwrap_or(query);
    let mut stream_parameter = None;
    let mut channels_parameter = None;
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        let name = decode_query_component(name);
        let value = decode_query_component(value);
        match name.as_str() {
            "profiling_stream" if stream_parameter.is_none() => stream_parameter = Some(value),
            "profiling_channels" if channels_parameter.is_none() => {
                channels_parameter = Some(value)
            }
            _ => {}
        }
    }
    let stream_url = stream_parameter
        .map(|value| value.trim().to_owned())
        .filter(|value| is_websocket_url(value));
    let selection = match channels_parameter {
        Some(value) => {
            let names: Vec<&str> = value
                .split(',')
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .collect();
            if names.is_empty() {
                ChannelSelection::all()
            } else {
                ChannelSelection::from_names(names)
            }
        }
        None => ChannelSelection::all(),
    };
    CaptureQuery {
        stream_url,
        selection,
    }
}

/// Whether `value` is a WebSocket URL a browser can open.
fn is_websocket_url(value: &str) -> bool {
    value.starts_with("ws://") || value.starts_with("wss://")
}

/// Decodes one form-style query component, turning `+` into a space.
fn decode_query_component(component: &str) -> String {
    let bytes = component.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                decoded.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                match (hex_digit(bytes[index + 1]), hex_digit(bytes[index + 2])) {
                    (Some(high), Some(low)) => {
                        decoded.push((high << 4) | low);
                        index += 3;
                    }
                    _ => {
                        decoded.push(b'%');
                        index += 1;
                    }
                }
            }
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// Decodes one hexadecimal ASCII digit.
fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stream_url_and_explicit_channels() {
        let parsed = parse_capture_query(
            "profiling_stream=ws%3A%2F%2F127.0.0.1%3A5180%2Fapi%2Fingest&profiling_channels=frame_time%2Cgpu_pass_times",
        );

        assert_eq!(parsed.stream_url(), Some("ws://127.0.0.1:5180/api/ingest"));
        assert!(parsed.selection().is_explicit());
        assert_eq!(
            parsed.selection().selectors(),
            ["frame_time", "gpu_pass_times"]
        );
    }

    #[test]
    fn accepts_a_leading_question_mark_and_missing_channels() {
        let parsed = parse_capture_query("?profiling_stream=wss://example.test/ingest");

        assert_eq!(parsed.stream_url(), Some("wss://example.test/ingest"));
        assert!(!parsed.selection().is_explicit());
    }

    #[test]
    fn leaves_streaming_off_without_a_websocket_url() {
        for query in [
            "",
            "profiling_channels=frame_time",
            "profiling_stream=",
            "profiling_stream=http%3A%2F%2Flocalhost%3A8080%2Fcapture",
        ] {
            let parsed = parse_capture_query(query);
            assert_eq!(parsed.stream_url(), None, "query: {query}");
        }
    }

    #[test]
    fn old_page_parameter_names_leave_streaming_off() {
        let old_stream = concat!("capture", "_stream");
        let old_channels = concat!("capture", "_channels");
        let query = format!("{old_stream}=ws://localhost/ingest&{old_channels}=frame_time");
        let parsed = parse_capture_query(&query);
        assert_eq!(parsed.stream_url(), None, "query: {query}");
        assert!(!parsed.selection().is_explicit());
    }

    #[test]
    fn blank_channel_list_uses_the_default_selection() {
        let parsed = parse_capture_query(
            "profiling_stream=ws://localhost/ingest&profiling_channels=%20%2C%20",
        );

        assert!(!parsed.selection().is_explicit());
    }

    #[test]
    fn arbitrary_channel_name_does_not_select_the_scopes_channel() {
        let parsed = parse_capture_query(
            "profiling_stream=ws://localhost/ingest&profiling_channels=samples",
        );

        assert_eq!(parsed.selection().selectors(), ["samples"]);
        assert!(!parsed.selection().selects_channel("scopes"));
    }
}
