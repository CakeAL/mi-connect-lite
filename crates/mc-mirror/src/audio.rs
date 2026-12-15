//! Audio formats carried alongside video in a Wi-Fi Display transport stream.

const ADTS_SAMPLE_RATES: [u32; 13] = [
    96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000,
    7_350,
];

/// Audio format at the host playback boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum AudioCodec {
    /// Raw AAC-LC access unit, with the ADTS header removed.
    AacLc = 0,
    /// Interleaved, signed, 16-bit little-endian PCM.
    PcmS16Le = 1,
}

/// One ordered audio packet or block of PCM samples.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioAccessUnit {
    /// Codec of the bytes in `data`.
    pub codec: AudioCodec,
    /// Audio sampling frequency in Hz.
    pub sample_rate: u32,
    /// Number of interleaved channels.
    pub channels: u8,
    /// Number of samples per channel.
    pub frame_count: u32,
    /// Presentation timestamp in the 90 kHz MPEG clock, when known.
    pub pts_90khz: Option<u64>,
    /// Encoded AAC packet or little-endian PCM samples.
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AudioStreamFormat {
    AacAdts,
    WfdPcm { sample_rate: u32 },
}

impl AudioStreamFormat {
    pub(crate) fn from_pmt(stream_type: u8, mut descriptors: &[u8]) -> Option<Self> {
        match stream_type {
            0x0f => Some(Self::AacAdts),
            0x83 => {
                while let [tag, length, tail @ ..] = descriptors {
                    let (data, rest) = tail.split_at_checked(usize::from(*length))?;
                    if *tag == 0x83
                        && let Some(sample_format) = data.first()
                    {
                        let sample_rate = match sample_format >> 5 {
                            1 => 44_100,
                            2 => 48_000,
                            _ => return None,
                        };
                        return Some(Self::WfdPcm { sample_rate });
                    }
                    descriptors = rest;
                }
                Some(Self::WfdPcm {
                    sample_rate: 48_000,
                })
            }
            _ => None,
        }
    }
}

pub(crate) fn decode_wfd_pcm(
    data: &[u8],
    sample_rate: u32,
    pts_90khz: Option<u64>,
) -> Option<AudioAccessUnit> {
    let [0xa0, _, _, _, samples @ ..] = data else {
        return None;
    };
    if samples.is_empty() || samples.len() % 4 != 0 {
        return None;
    }
    let mut data = samples.to_vec();
    for sample in data.as_chunks_mut::<2>().0 {
        sample.swap(0, 1);
    }
    Some(AudioAccessUnit {
        codec: AudioCodec::PcmS16Le,
        sample_rate,
        channels: 2,
        frame_count: u32::try_from(samples.len() / 4).ok()?,
        pts_90khz,
        data,
    })
}

#[derive(Debug, Default)]
pub(crate) struct AdtsStream {
    buffer: Vec<u8>,
    next_pts: Option<u64>,
}

impl AdtsStream {
    pub(crate) fn reset(&mut self) {
        self.buffer.clear();
        self.next_pts = None;
    }

    pub(crate) fn push(
        &mut self,
        data: &[u8],
        pts: Option<u64>,
        mut emit: impl FnMut(AudioAccessUnit),
    ) {
        if self.buffer.is_empty() && pts.is_some() {
            self.next_pts = pts;
        }
        self.buffer.extend_from_slice(data);
        let mut consumed = 0;
        while let Some(header) = self.buffer[consumed..].get(..7) {
            if header[0] != 0xff || header[1] & 0xf6 != 0xf0 {
                consumed += 1;
                continue;
            }
            let header_len = if header[1] & 1 == 1 { 7 } else { 9 };
            let length = (usize::from(header[3] & 3) << 11)
                | (usize::from(header[4]) << 3)
                | (usize::from(header[5]) >> 5);
            if length <= header_len {
                consumed += 1;
                continue;
            }
            let Some(frame) = self.buffer.get(consumed..consumed + length) else {
                break;
            };
            consumed += length;
            let channels = ((header[2] & 1) << 2) | (header[3] >> 6);
            let sample_rate_index = (header[2] >> 2) & 0x0f;
            let Some(&sample_rate) = ADTS_SAMPLE_RATES.get(usize::from(sample_rate_index)) else {
                continue;
            };
            // WFD negotiates AAC-LC. A frame carries one AAC block per ADTS packet.
            if header[2] >> 6 != 1 || header[6] & 3 != 0 || !(1..=2).contains(&channels) {
                continue;
            }
            emit(AudioAccessUnit {
                codec: AudioCodec::AacLc,
                sample_rate,
                channels,
                frame_count: 1024,
                pts_90khz: self.next_pts,
                data: frame[header_len..].to_vec(),
            });
            self.next_pts = self
                .next_pts
                .map(|pts| (pts + 90_000 * 1024 / u64::from(sample_rate)) & ((1 << 33) - 1));
        }
        self.buffer.drain(..consumed);
    }
}
