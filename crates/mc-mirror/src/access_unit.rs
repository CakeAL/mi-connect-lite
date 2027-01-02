//! Unified H.264 / HEVC Annex-B access unit parser and SPS VUI color metadata decoder.
//!
//! Shared by both Windows (`Media Foundation` / `D3D11 VideoProcessor`) and
//! macOS (`VideoToolbox`) so parameter-set splitting, 4-byte length-prefixed
//! AVCC/HVCC payload assembly, and VUI color matrix extraction live in one
//! tested Rust module.

use crate::ts_demux::{VideoCodec, split_annex_b_nalus};

/// YCbCr color matrix signaled by SPS VUI `matrix_coeffs`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum VideoColorMatrix {
    /// ITU-R BT.709 (`matrix_coeffs = 1`), default for HD streams.
    #[default]
    Bt709 = 1,
    /// ITU-R BT.601 (`matrix_coeffs = 5 | 6`).
    Bt601 = 6,
    /// ITU-R BT.2020 (`matrix_coeffs = 9 | 10`).
    Bt2020 = 9,
}

/// Color description extracted from an H.264 or HEVC SPS VUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoColorInfo {
    /// Matrix coefficients (`BT.709` / `BT.601` / `BT.2020`).
    pub matrix: VideoColorMatrix,
    /// `true` when `video_full_range_flag == 1` (`0..255` instead of `16..235`).
    pub full_range: bool,
    /// Raw `colour_primaries` code when `colour_description_present_flag == 1`.
    pub colour_primaries: Option<u8>,
    /// Raw `transfer_characteristics` code when `colour_description_present_flag == 1`.
    pub transfer_characteristics: Option<u8>,
}

impl Default for VideoColorInfo {
    fn default() -> Self {
        Self {
            matrix: VideoColorMatrix::Bt709,
            full_range: false,
            colour_primaries: None,
            transfer_characteristics: None,
        }
    }
}

/// Parameter sets and length-prefixed sample payload extracted from one Annex-B access unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedVideoAccessUnit {
    /// HEVC VPS NAL units (empty for H.264).
    pub vps_list: Vec<Vec<u8>>,
    /// H.264 or HEVC SPS NAL units.
    pub sps_list: Vec<Vec<u8>>,
    /// H.264 or HEVC PPS NAL units.
    pub pps_list: Vec<Vec<u8>>,
    /// 4-byte big-endian length-prefixed AVCC/HVCC sample bytes (parameter sets & AUD excluded).
    pub sample_payload: Vec<u8>,
    /// `true` when the access unit contains at least one coded video slice.
    pub contains_media_slice: bool,
    /// Color metadata parsed from an SPS in this access unit, if present.
    pub color_info: Option<VideoColorInfo>,
}

/// Parses an Annex-B access unit into parameter sets, AVCC/HVCC sample payload, and VUI color info.
#[must_use]
pub fn parse_access_unit(annex_b: &[u8], codec: VideoCodec) -> ParsedVideoAccessUnit {
    let mut vps_list = Vec::new();
    let mut sps_list = Vec::new();
    let mut pps_list = Vec::new();
    let mut sample_payload = Vec::with_capacity(annex_b.len());
    let mut contains_media_slice = false;
    let mut color_info = None;

    for raw_nal in split_annex_b_nalus(annex_b) {
        let nal = trim_trailing_zeros(raw_nal);
        let Some(&header) = nal.first() else {
            continue;
        };
        match codec {
            VideoCodec::H264 => match header & 0x1F {
                7 => {
                    if color_info.is_none() && nal.len() > 1 {
                        color_info = h264_sps_color_info(&nal[1..]);
                    }
                    sps_list.push(nal.to_vec());
                    continue;
                }
                8 => {
                    pps_list.push(nal.to_vec());
                    continue;
                }
                9 => continue, // AUD
                1..=5 | 19..=21 => contains_media_slice = true,
                _ => {}
            },
            VideoCodec::Hevc => match (header >> 1) & 0x3F {
                32 => {
                    vps_list.push(nal.to_vec());
                    continue;
                }
                33 => {
                    if color_info.is_none() && nal.len() > 2 {
                        color_info = hevc_sps_color_info(&nal[2..]);
                    }
                    sps_list.push(nal.to_vec());
                    continue;
                }
                34 => {
                    pps_list.push(nal.to_vec());
                    continue;
                }
                35 => continue, // AUD
                0..=31 => contains_media_slice = true,
                _ => {}
            },
        }
        if let Ok(len) = u32::try_from(nal.len()) {
            sample_payload.extend_from_slice(&len.to_be_bytes());
            sample_payload.extend_from_slice(nal);
        }
    }

    ParsedVideoAccessUnit {
        vps_list,
        sps_list,
        pps_list,
        sample_payload,
        contains_media_slice,
        color_info,
    }
}

/// Extracts SPS VUI color metadata from an Annex-B access unit without allocating
/// parameter-set copies or an AVCC/HVCC payload.
#[must_use]
pub fn parse_color_info(annex_b: &[u8]) -> Option<VideoColorInfo> {
    for raw_nal in split_annex_b_nalus(annex_b) {
        let nal = trim_trailing_zeros(raw_nal);
        let Some(&b0) = nal.first() else {
            continue;
        };
        if nal.len() > 2 && (b0 & 0x80) == 0 && ((b0 >> 1) & 0x3F) == 33 {
            if let Some(info) = hevc_sps_color_info(&nal[2..]) {
                return Some(info);
            }
        } else if nal.len() > 1
            && (b0 & 0x1F) == 7
            && let Some(info) = h264_sps_color_info(&nal[1..])
        {
            return Some(info);
        }
    }
    None
}

fn trim_trailing_zeros(mut nal: &[u8]) -> &[u8] {
    while let [rest @ .., 0] = nal {
        nal = rest;
    }
    nal
}

/// Removes emulation-prevention bytes (`00 00 03`) from a NAL payload.
fn rbsp_from_ebsp(ebsp: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(ebsp.len());
    let mut zeros = 0_u8;
    for &byte in ebsp {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        out.push(byte);
        zeros = if byte == 0 { zeros + 1 } else { 0 };
    }
    out
}

struct BitReader<'a> {
    data: &'a [u8],
    bit: usize,
}

impl<'a> BitReader<'a> {
    const fn new(data: &'a [u8]) -> Self {
        Self { data, bit: 0 }
    }

    fn u(&mut self, bits: u32) -> Option<u32> {
        let count = usize::try_from(bits).ok()?;
        let total = self.bit.checked_add(count)?;
        if total > self.data.len() * 8 {
            return None;
        }
        let mut value = 0_u32;
        for _ in 0..count {
            let byte = self.data[self.bit >> 3];
            value = (value << 1) | u32::from((byte >> (7 - (self.bit & 7))) & 1);
            self.bit += 1;
        }
        Some(value)
    }

    fn flag(&mut self) -> Option<bool> {
        Some(self.u(1)? == 1)
    }

    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0_u32;
        while self.u(1)? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        let rest = if zeros == 0 { 0 } else { self.u(zeros)? };
        (1_u32 << zeros).checked_sub(1)?.checked_add(rest)
    }

    fn se(&mut self) -> Option<i32> {
        let code = self.ue()?;
        let mag = i32::try_from(code.div_ceil(2)).ok()?;
        if code & 1 == 1 { Some(mag) } else { Some(-mag) }
    }
}

fn skip_hevc_profile(br: &mut BitReader<'_>) -> Option<()> {
    br.u(2)?; // general_profile_space
    br.u(1)?; // general_tier_flag
    br.u(5)?; // general_profile_idc
    br.u(32)?; // compatibility flags
    br.u(4)?; // progressive / interlaced / non-packed / frame-only
    br.u(32)?; // constraint flags high
    br.u(12)?; // constraint flags low
    Some(())
}

fn skip_hevc_profile_tier_level(
    br: &mut BitReader<'_>,
    profile_present: bool,
    max_sub_layers_minus1: u32,
) -> Option<()> {
    if profile_present {
        skip_hevc_profile(br)?;
        br.u(8)?; // general_level_idc
    }
    let mut profile_flags = 0_u32;
    let mut level_flags = 0_u32;
    for i in 0..max_sub_layers_minus1 {
        if br.flag()? {
            profile_flags |= 1 << i;
        }
        if br.flag()? {
            level_flags |= 1 << i;
        }
    }
    if max_sub_layers_minus1 > 0 {
        for _ in max_sub_layers_minus1..8 {
            br.u(2)?;
        }
    }
    for i in 0..max_sub_layers_minus1 {
        if profile_flags & (1 << i) != 0 {
            skip_hevc_profile(br)?;
        }
        if level_flags & (1 << i) != 0 {
            br.u(8)?;
        }
    }
    Some(())
}

fn hevc_sps_color_info(nal_payload: &[u8]) -> Option<VideoColorInfo> {
    let rbsp = rbsp_from_ebsp(nal_payload);
    let mut br = BitReader::new(&rbsp);
    br.u(4)?; // sps_video_parameter_set_id
    let max_sub_layers_minus1 = br.u(3)?;
    br.u(1)?; // sps_temporal_id_nesting_flag
    skip_hevc_profile_tier_level(&mut br, true, max_sub_layers_minus1)?;
    br.ue()?; // sps_seq_parameter_set_id
    if br.ue()? == 3 {
        br.u(1)?; // separate_colour_plane_flag
    }
    br.ue()?; // pic_width_in_luma_samples
    br.ue()?; // pic_height_in_luma_samples
    if br.flag()? {
        for _ in 0..4 {
            br.ue()?;
        }
    }
    br.ue()?; // bit_depth_luma_minus8
    br.ue()?; // bit_depth_chroma_minus8
    let log2_max_poc = br.ue()? + 4;
    let ordering_present = br.flag()?;
    let first_layer = if ordering_present {
        0
    } else {
        max_sub_layers_minus1
    };
    for _ in first_layer..=max_sub_layers_minus1 {
        br.ue()?;
        br.ue()?;
        br.ue()?;
    }
    for _ in 0..6 {
        br.ue()?;
    }
    if br.flag()? && br.flag()? {
        return None; // scaling_list_data_present_flag
    }
    br.u(1)?; // amp_enabled_flag
    br.u(1)?; // sample_adaptive_offset_enabled_flag
    if br.flag()? {
        br.u(4)?;
        br.u(4)?;
        br.ue()?;
        br.ue()?;
        br.u(1)?;
    }
    skip_hevc_short_term_rps(&mut br)?;
    if br.flag()? {
        let count = br.ue()?;
        for _ in 0..count {
            br.u(log2_max_poc)?;
            br.u(1)?;
        }
    }
    br.u(1)?; // sps_temporal_mvp_enabled_flag
    br.u(1)?; // strong_intra_smoothing_enabled_flag
    if !br.flag()? {
        return None; // vui_parameters_present_flag
    }
    parse_vui_color(&mut br)
}

fn skip_hevc_short_term_rps(br: &mut BitReader<'_>) -> Option<()> {
    let num_st_rps = br.ue()?;
    let mut delta_pocs: Vec<u32> = Vec::new();
    for idx in 0..num_st_rps {
        let inter_pred = idx != 0 && br.flag()?;
        if inter_pred {
            br.u(1)?; // delta_rps_sign
            br.ue()?; // abs_delta_rps_minus1
            let ref_count = delta_pocs.last().copied().unwrap_or(0);
            let mut count = 0_u32;
            for _ in 0..=ref_count {
                if !br.flag()? {
                    br.u(1)?;
                }
                count += 1;
            }
            delta_pocs.push(count);
        } else {
            let negative = br.ue()?;
            let positive = br.ue()?;
            for _ in 0..negative {
                br.ue()?;
                br.u(1)?;
            }
            for _ in 0..positive {
                br.ue()?;
                br.u(1)?;
            }
            delta_pocs.push(negative + positive);
        }
    }
    Some(())
}

fn h264_sps_color_info(nal_payload: &[u8]) -> Option<VideoColorInfo> {
    let rbsp = rbsp_from_ebsp(nal_payload);
    let mut br = BitReader::new(&rbsp);
    let profile_idc = br.u(8)?;
    br.u(8)?; // constraint flags + reserved
    br.u(8)?; // level_idc
    br.ue()?; // seq_parameter_set_id
    if matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        let chroma_format_idc = br.ue()?;
        if chroma_format_idc == 3 {
            br.u(1)?; // separate_colour_plane_flag
        }
        br.ue()?; // bit_depth_luma_minus8
        br.ue()?; // bit_depth_chroma_minus8
        br.u(1)?; // qpprime_y_zero_transform_bypass_flag
        if br.flag()? {
            return None; // seq_scaling_matrix_present_flag
        }
    }
    br.ue()?; // log2_max_frame_num_minus4
    let pic_order_cnt_type = br.ue()?;
    if pic_order_cnt_type == 0 {
        br.ue()?; // log2_max_pic_order_cnt_lsb_minus4
    } else if pic_order_cnt_type == 1 {
        br.u(1)?;
        br.se()?;
        br.se()?;
        let count = br.ue()?;
        for _ in 0..count {
            br.se()?;
        }
    }
    br.ue()?; // max_num_ref_frames
    br.u(1)?; // gaps_in_frame_num_value_allowed_flag
    br.ue()?; // pic_width_in_mbs_minus1
    br.ue()?; // pic_height_in_map_units_minus1
    if !br.flag()? {
        br.u(1)?; // mb_adaptive_frame_field_flag
    }
    br.u(1)?; // direct_8x8_inference_flag
    if br.flag()? {
        for _ in 0..4 {
            br.ue()?;
        }
    }
    if !br.flag()? {
        return None; // vui_parameters_present_flag
    }
    parse_vui_color(&mut br)
}

fn parse_vui_color(br: &mut BitReader<'_>) -> Option<VideoColorInfo> {
    if br.flag()? {
        let aspect_ratio_idc = br.u(8)?;
        if aspect_ratio_idc == 255 {
            br.u(16)?;
            br.u(16)?;
        }
    }
    if br.flag()? {
        br.u(1)?; // overscan_appropriate_flag
    }
    if !br.flag()? {
        return None; // video_signal_type_present_flag
    }
    br.u(3)?; // video_format
    let full_range = br.flag()?;
    let (matrix, colour_primaries, transfer_characteristics) = if br.flag()? {
        let primaries = u8::try_from(br.u(8)?).ok();
        let transfer = u8::try_from(br.u(8)?).ok();
        let matrix = match br.u(8)? {
            1 => VideoColorMatrix::Bt709,
            5 | 6 => VideoColorMatrix::Bt601,
            9 | 10 => VideoColorMatrix::Bt2020,
            _ => VideoColorMatrix::default(),
        };
        (matrix, primaries, transfer)
    } else {
        (VideoColorMatrix::default(), None, None)
    };
    Some(VideoColorInfo {
        matrix,
        full_range,
        colour_primaries,
        transfer_characteristics,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct BitWriter {
        bytes: Vec<u8>,
        cur: u8,
        used: u8,
    }

    impl BitWriter {
        fn new() -> Self {
            Self {
                bytes: Vec::new(),
                cur: 0,
                used: 0,
            }
        }

        fn u(&mut self, bits: u32, val: u32) {
            for shift in (0..bits).rev() {
                self.cur = (self.cur << 1) | u8::try_from((val >> shift) & 1).unwrap_or(0);
                self.used += 1;
                if self.used == 8 {
                    self.bytes.push(self.cur);
                    self.cur = 0;
                    self.used = 0;
                }
            }
        }

        fn ue(&mut self, val: u32) {
            let code = val + 1;
            let bits = 32 - code.leading_zeros();
            self.u(bits - 1, 0);
            self.u(bits, code);
        }

        fn finish(mut self) -> Vec<u8> {
            if self.used > 0 {
                self.bytes.push(self.cur << (8 - self.used));
            }
            self.bytes
        }
    }

    #[test]
    fn parses_h264_access_unit_and_builds_avcc_payload() {
        let mut annex_b = Vec::new();
        annex_b.extend_from_slice(&[0, 0, 0, 1, 0x67, 0x64, 0x00, 0x28]); // SPS
        annex_b.extend_from_slice(&[0, 0, 0, 1, 0x68, 0xEE, 0x3C, 0xB0]); // PPS
        annex_b.extend_from_slice(&[0, 0, 1, 0x09, 0x10]); // AUD (stripped)
        annex_b.extend_from_slice(&[0, 0, 0, 1, 0x65, 0xAA, 0xBB, 0x00, 0x00]); // IDR + trailing zeros

        let parsed = parse_access_unit(&annex_b, VideoCodec::H264);
        assert_eq!(parsed.vps_list.len(), 0);
        assert_eq!(parsed.sps_list, vec![vec![0x67, 0x64, 0x00, 0x28]]);
        assert_eq!(parsed.pps_list, vec![vec![0x68, 0xEE, 0x3C, 0xB0]]);
        assert!(parsed.contains_media_slice);
        assert_eq!(parsed.sample_payload, vec![0, 0, 0, 3, 0x65, 0xAA, 0xBB]);
    }

    #[test]
    fn parses_hevc_sps_vui_color_matrix_and_full_range() {
        let mut w = BitWriter::new();
        w.u(4, 0); // vps_id
        w.u(3, 0); // max_sub_layers_minus1
        w.u(1, 1); // nesting
        // profile_tier_level (88 + 8 = 96 bits)
        w.u(2, 0);
        w.u(1, 0);
        w.u(5, 1); // Main
        w.u(32, 0);
        w.u(4, 0);
        w.u(32, 0);
        w.u(12, 0);
        w.u(8, 120); // level
        w.ue(0); // sps_id
        w.ue(1); // chroma 4:2:0
        w.ue(1280);
        w.ue(720);
        w.u(1, 0); // conformance window
        w.ue(0); // bit_depth_luma
        w.ue(0); // bit_depth_chroma
        w.ue(4); // log2_max_poc_minus4
        w.u(1, 1); // ordering_present
        w.ue(1);
        w.ue(0);
        w.ue(0);
        for _ in 0..6 {
            w.ue(0);
        }
        w.u(1, 0); // scaling_list_enabled
        w.u(1, 0); // amp
        w.u(1, 0); // sao
        w.u(1, 0); // pcm
        w.ue(0); // num_st_rps
        w.u(1, 0); // long_term_ref_pics
        w.u(1, 0); // tmvp
        w.u(1, 0); // strong_intra_smoothing
        w.u(1, 1); // vui_parameters_present
        w.u(1, 0); // aspect_ratio_info_present
        w.u(1, 0); // overscan_info_present
        w.u(1, 1); // video_signal_type_present
        w.u(3, 5); // video_format = unspecified
        w.u(1, 1); // full_range = true
        w.u(1, 1); // colour_description_present
        w.u(8, 5); // BT.601 primaries
        w.u(8, 6); // BT.601 transfer
        w.u(8, 6); // BT.601 matrix_coeffs
        w.u(1, 1); // rbsp_trailing_bits (prevents trailing 0x00 trimming)

        let mut annex_b = vec![0, 0, 0, 1, (33 << 1), 0x01];
        annex_b.extend_from_slice(&w.finish());

        let parsed = parse_access_unit(&annex_b, VideoCodec::Hevc);
        assert_eq!(parsed.sps_list.len(), 1);
        assert!(!parsed.contains_media_slice);
        assert_eq!(
            parsed.color_info,
            Some(VideoColorInfo {
                matrix: VideoColorMatrix::Bt601,
                full_range: true,
                colour_primaries: Some(5),
                transfer_characteristics: Some(6),
            })
        );
        assert_eq!(parse_color_info(&annex_b), parsed.color_info);
    }
}
