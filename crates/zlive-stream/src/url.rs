use anyhow::{Result, anyhow};
use zlive_core::{DestinationConfig, PlatformKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RtmpScheme {
    Rtmp,
    Rtmps,
}

impl RtmpScheme {
    pub const fn default_port(self) -> u16 {
        match self {
            Self::Rtmp => 1935,
            Self::Rtmps => 443,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rtmp => "rtmp",
            Self::Rtmps => "rtmps",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSrtUrl {
    pub host: String,
    pub port: u16,
    pub stream_id: Option<String>,
    pub latency_ms: u16,
}

impl ParsedSrtUrl {
    pub const DEFAULT_PORT: u16 = 9000;
    pub const DEFAULT_LATENCY_MS: u16 = 120;

    /// Parses an `srt://host:port[?streamid=...&latency=...]` URL, falling back to `stream_key`
    /// as the SRT `streamid` when no `streamid` query parameter is provided.
    pub fn parse(server_url: &str, stream_key: &str) -> Result<Self> {
        let raw_url = server_url.trim();
        let rest = strip_prefix_ignore_ascii_case(raw_url, "srt://")
            .ok_or_else(|| anyhow!("La URL SRT debe comenzar por srt:// (recibido: {raw_url})"))?;

        let (authority, query) = match rest.find('?') {
            Some(q_idx) => (rest[..q_idx].trim_end_matches('/'), &rest[q_idx + 1..]),
            None => (rest.trim_end_matches('/'), ""),
        };

        if authority.is_empty() {
            return Err(anyhow!("Falta el host en la URL SRT"));
        }

        let (host, port, _) = parse_authority(authority, Self::DEFAULT_PORT)?;
        if host.is_empty() {
            return Err(anyhow!("Host SRT inválido"));
        }

        let mut stream_id = None;
        let mut latency_ms = Self::DEFAULT_LATENCY_MS;
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            if let Some((k, v)) = pair.split_once('=') {
                if k.eq_ignore_ascii_case("streamid") && !v.is_empty() {
                    stream_id = Some(v.to_string());
                } else if k.eq_ignore_ascii_case("latency")
                    && let Ok(ms) = v.parse::<u16>()
                {
                    latency_ms = ms.clamp(20, 4000);
                }
            }
        }

        if stream_id.is_none() {
            let trimmed_key = stream_key.trim();
            if !trimmed_key.is_empty() {
                stream_id = Some(trimmed_key.to_string());
            }
        }

        Ok(Self {
            host,
            port,
            stream_id,
            latency_ms,
        })
    }

    pub fn socket_addr_string(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamTargetUrl {
    Rtmp(ParsedRtmpUrl),
    Srt(ParsedSrtUrl),
}

impl StreamTargetUrl {
    pub fn parse_destination(dest: &DestinationConfig) -> Result<Self> {
        if strip_prefix_ignore_ascii_case(dest.server_url.trim(), "srt://").is_some() {
            Ok(Self::Srt(ParsedSrtUrl::parse(
                &dest.server_url,
                &dest.stream_key,
            )?))
        } else {
            Ok(Self::Rtmp(ParsedRtmpUrl::parse_destination(dest)?))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedRtmpUrl {
    pub scheme: RtmpScheme,
    pub host: String,
    pub port: u16,
    pub app: String,
    pub tc_url: String,
    pub stream_key: String,
}

impl ParsedRtmpUrl {
    /// Parses a server URL (`rtmp://` or `rtmps://`) and stream key into RTMP connection fields,
    /// preserving explicit ports and query parameters needed by Twitch, YouTube, Kick, TikTok, and IG.
    pub fn parse(server_url: &str, stream_key: &str) -> Result<Self> {
        let raw_url = server_url.trim();
        if raw_url.is_empty() {
            return Err(anyhow!("La URL del servidor RTMP está vacía"));
        }

        let (scheme, rest) = if let Some(r) = strip_prefix_ignore_ascii_case(raw_url, "rtmps://") {
            (RtmpScheme::Rtmps, r)
        } else if let Some(r) = strip_prefix_ignore_ascii_case(raw_url, "rtmp://") {
            (RtmpScheme::Rtmp, r)
        } else {
            return Err(anyhow!(
                "La URL debe comenzar por rtmp:// o rtmps:// (recibido: {raw_url})"
            ));
        };

        let (authority, path_and_query) = match rest.find('/') {
            Some(idx) => (&rest[..idx], &rest[idx + 1..]),
            None => (rest, ""),
        };

        if authority.is_empty() {
            return Err(anyhow!("Falta el host en la URL RTMP"));
        }

        let (host, port, explicit_port) = parse_authority(authority, scheme.default_port())?;
        if host.is_empty() {
            return Err(anyhow!("Host RTMP inválido"));
        }

        let clean_key = stream_key.trim().trim_start_matches('/').to_string();
        if clean_key.is_empty() {
            return Err(anyhow!("Falta la clave de emisión (Stream Key)"));
        }

        // Preserve any query parameters attached to the server app path (e.g. `live?token=...`),
        // while trimming trailing slashes on the path portion.
        let app = match path_and_query.find('?') {
            Some(q_idx) => {
                let p = path_and_query[..q_idx].trim_matches('/');
                let q = &path_and_query[q_idx..];
                if p.is_empty() {
                    return Err(anyhow!("Falta la aplicación RTMP en la URL (ej. /app o /live)"));
                }
                format!("{p}{q}")
            }
            None => {
                let p = path_and_query.trim_matches('/');
                if p.is_empty() {
                    return Err(anyhow!("Falta la aplicación RTMP en la URL (ej. /app o /live)"));
                }
                p.to_string()
            }
        };

        let host_fmt = if host.contains(':') {
            format!("[{host}]")
        } else {
            host.clone()
        };
        let tc_url = if explicit_port {
            format!("{}://{}:{}/{}", scheme.as_str(), host_fmt, port, app)
        } else {
            format!("{}://{}/{}", scheme.as_str(), host_fmt, app)
        };

        Ok(Self {
            scheme,
            host,
            port,
            app,
            tc_url,
            stream_key: clean_key,
        })
    }

    pub fn socket_addr_string(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// Parses a `DestinationConfig` into a `ParsedRtmpUrl`, automatically appending
    /// `bandwidthtest=true` when `twitch_bandwidth_test` is enabled for Twitch destinations.
    pub fn parse_destination(dest: &DestinationConfig) -> Result<Self> {
        let mut parsed = Self::parse(&dest.server_url, &dest.stream_key)?;
        if dest.platform == PlatformKind::Twitch
            && dest.twitch_bandwidth_test
            && !parsed
                .stream_key
                .to_ascii_lowercase()
                .contains("bandwidthtest=")
        {
            if parsed.stream_key.contains('?') {
                parsed.stream_key.push_str("&bandwidthtest=true");
            } else {
                parsed.stream_key.push_str("?bandwidthtest=true");
            }
        }
        Ok(parsed)
    }
}

fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn parse_authority(authority: &str, default_port: u16) -> Result<(String, u16, bool)> {
    if let Some(after_bracket) = authority.strip_prefix('[') {
        let end = after_bracket
            .find(']')
            .ok_or_else(|| anyhow!("Host IPv6 sin corchete de cierre"))?;
        let host = after_bracket[..end].to_string();
        let rem = &after_bracket[end + 1..];
        if rem.is_empty() {
            Ok((host, default_port, false))
        } else if let Some(port_str) = rem.strip_prefix(':') {
            let port: u16 = port_str
                .parse()
                .map_err(|_| anyhow!("Puerto RTMP inválido: '{port_str}'"))?;
            Ok((host, port, true))
        } else {
            Err(anyhow!("Autoridad IPv6 inválida: '{authority}'"))
        }
    } else if let Some(colon_idx) = authority.rfind(':') {
        let host = authority[..colon_idx].to_string();
        let port_str = &authority[colon_idx + 1..];
        let port: u16 = port_str
            .parse()
            .map_err(|_| anyhow!("Puerto RTMP inválido: '{port_str}'"))?;
        Ok((host, port, true))
    } else {
        Ok((authority.to_string(), default_port, false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_twitch_youtube_tiktok_and_instagram_urls() {
        let twitch = ParsedRtmpUrl::parse("rtmps://live.twitch.tv/app/", "live_123_xyz").unwrap();
        assert_eq!(twitch.scheme, RtmpScheme::Rtmps);
        assert_eq!(twitch.host, "live.twitch.tv");
        assert_eq!(twitch.port, 443);
        assert_eq!(twitch.app, "app");
        assert_eq!(twitch.tc_url, "rtmps://live.twitch.tv/app");
        assert_eq!(twitch.stream_key, "live_123_xyz");

        let ig = ParsedRtmpUrl::parse(
            "rtmps://live-upload.instagram.com:443/rtmp/",
            "17999?s_efg=abc&s_ps=1",
        )
        .unwrap();
        assert_eq!(ig.port, 443);
        assert_eq!(ig.app, "rtmp");
        assert_eq!(ig.tc_url, "rtmps://live-upload.instagram.com:443/rtmp");
        assert_eq!(ig.stream_key, "17999?s_efg=abc&s_ps=1");

        let tiktok = ParsedRtmpUrl::parse(
            "rtmp://push.tiktokv.com/live/",
            "/stream-99?expire=123&sign=abc",
        )
        .unwrap();
        assert_eq!(tiktok.scheme, RtmpScheme::Rtmp);
        assert_eq!(tiktok.port, 1935);
        assert_eq!(tiktok.app, "live");
        assert_eq!(tiktok.stream_key, "stream-99?expire=123&sign=abc");
    }

    #[test]
    fn rejects_missing_stream_key_or_invalid_scheme() {
        assert!(ParsedRtmpUrl::parse("https://example.com/live", "key").is_err());
        assert!(ParsedRtmpUrl::parse("rtmp://127.0.0.1/live", "   ").is_err());
        assert!(ParsedRtmpUrl::parse("rtmp://127.0.0.1/", "key").is_err());
    }

    #[test]
    fn appends_twitch_bandwidth_test_flag_safely() {
        let base = DestinationConfig {
            id: "t1".to_string(),
            name: "Twitch".to_string(),
            platform: PlatformKind::Twitch,
            canvas: zlive_core::CanvasKind::Horizontal,
            enabled: true,
            server_url: PlatformKind::Twitch.default_rtmp_url().to_string(),
            stream_key: "live_abc".to_string(),
            chat_channel: String::new(),
            twitch_bandwidth_test: true,
        };
        let p1 = ParsedRtmpUrl::parse_destination(&base).unwrap();
        assert_eq!(p1.stream_key, "live_abc?bandwidthtest=true");

        let mut with_query = base.clone();
        with_query.stream_key = "live_abc?foo=1".to_string();
        let p2 = ParsedRtmpUrl::parse_destination(&with_query).unwrap();
        assert_eq!(p2.stream_key, "live_abc?foo=1&bandwidthtest=true");

        let mut already = base.clone();
        already.stream_key = "live_abc?bandwidthtest=true".to_string();
        let p3 = ParsedRtmpUrl::parse_destination(&already).unwrap();
        assert_eq!(p3.stream_key, "live_abc?bandwidthtest=true");

        let mut yt = base;
        yt.platform = PlatformKind::YouTube;
        let p4 = ParsedRtmpUrl::parse_destination(&yt).unwrap();
        assert_eq!(p4.stream_key, "live_abc");
    }

    #[test]
    fn parses_srt_urls_with_streamid_and_latency() {
        let srt = ParsedSrtUrl::parse("srt://ingest.example.com:9001?latency=200", "secret_sid")
            .unwrap();
        assert_eq!(srt.host, "ingest.example.com");
        assert_eq!(srt.port, 9001);
        assert_eq!(srt.latency_ms, 200);
        assert_eq!(srt.stream_id.as_deref(), Some("secret_sid"));

        let srt2 = ParsedSrtUrl::parse("srt://127.0.0.1?streamid=#!::r=live/test,m=publish", "")
            .unwrap();
        assert_eq!(srt2.port, 9000);
        assert_eq!(srt2.latency_ms, 120);
        assert_eq!(srt2.stream_id.as_deref(), Some("#!::r=live/test,m=publish"));
    }
}
