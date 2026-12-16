//! mfenc: encode raw BGRA frames (stdin) + optional 16-bit PCM WAV into an H.264/AAC MP4
//! with the encoders that ship with Windows (Media Foundation Sink Writer).
//!
//! usage: mfenc <out.mp4> <width> <height> <fps> <video_kbps> [audio.wav] [--sw]
//!   frames: width*height*4 bytes each, B G R X order, top row first, until EOF.
//!   --sw  disable hardware encoders (default: allow them, e.g. NVENC through MF).

use std::io::Read;
use windows::core::{Result, HSTRING};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

struct Wav {
    rate: u32,
    channels: u16,
    data: Vec<u8>, // interleaved s16le
}

fn read_wav(path: &str) -> Wav {
    let b = std::fs::read(path).expect("read wav");
    assert!(&b[0..4] == b"RIFF" && &b[8..12] == b"WAVE", "not a WAV file");
    let (mut rate, mut channels, mut bits) = (0u32, 0u16, 0u16);
    let mut i = 12;
    let mut data = Vec::new();
    while i + 8 <= b.len() {
        let id = &b[i..i + 4];
        let len = u32::from_le_bytes(b[i + 4..i + 8].try_into().unwrap()) as usize;
        let body = &b[i + 8..(i + 8 + len).min(b.len())];
        if id == b"fmt " {
            channels = u16::from_le_bytes(body[2..4].try_into().unwrap());
            rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
            bits = u16::from_le_bytes(body[14..16].try_into().unwrap());
        } else if id == b"data" {
            data = body.to_vec();
        }
        i += 8 + len + (len & 1);
    }
    assert!(bits == 16, "WAV must be 16-bit PCM");
    Wav { rate, channels, data }
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let pos: Vec<&String> = args.iter().skip(1).filter(|a| !a.starts_with("--")).collect();
    if pos.len() < 5 {
        eprintln!("usage: mfenc <out.mp4> <width> <height> <fps> <video_kbps> [audio.wav] [--sw]");
        std::process::exit(2);
    }
    let out = pos[0].clone();
    let w: u32 = pos[1].parse().unwrap();
    let h: u32 = pos[2].parse().unwrap();
    let fps: u32 = pos[3].parse().unwrap();
    let kbps: u32 = pos[4].parse().unwrap();
    let wav = pos.get(5).map(|p| read_wav(p));
    let hw = !args.iter().any(|a| a == "--sw");

    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;

        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 4)?;
        let attrs = attrs.unwrap();
        attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, hw as u32)?;
        attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
        attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
        let _ = std::fs::remove_file(&out);
        let writer = MFCreateSinkWriterFromURL(&HSTRING::from(out.as_str()), None, &attrs)?;

        let size = ((w as u64) << 32) | h as u64;
        let rate = ((fps as u64) << 32) | 1;
        let par = (1u64 << 32) | 1;

        // --- video
        let vout = MFCreateMediaType()?;
        vout.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        vout.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        vout.SetUINT32(&MF_MT_AVG_BITRATE, kbps * 1000)?;
        vout.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        vout.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
        vout.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
        vout.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, par)?;
        vout.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
        vout.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        vout.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        vout.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        vout.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        let vs = writer.AddStream(&vout)?;

        let vin = MFCreateMediaType()?;
        vin.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        vin.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        vin.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        vin.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
        vin.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
        vin.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, par)?;
        vin.SetUINT32(&MF_MT_DEFAULT_STRIDE, w * 4)?; // positive stride = top-down rows
        writer.SetInputMediaType(vs, &vin, None)?;

        // --- audio
        let mut astream = None;
        if let Some(wav) = &wav {
            let aout = MFCreateMediaType()?;
            aout.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            aout.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
            aout.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            aout.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, wav.rate)?;
            aout.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, wav.channels as u32)?;
            aout.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24000)?; // 192 kbps
            let s = writer.AddStream(&aout)?;
            let ain = MFCreateMediaType()?;
            ain.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            ain.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
            ain.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            ain.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, wav.rate)?;
            ain.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, wav.channels as u32)?;
            ain.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, wav.channels as u32 * 2)?;
            ain.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, wav.rate * wav.channels as u32 * 2)?;
            writer.SetInputMediaType(s, &ain, None)?;
            astream = Some(s);
        }

        writer.BeginWriting()?;

        let frame_bytes = (w * h * 4) as usize;
        let mut frame = vec![0u8; frame_bytes];
        let mut stdin = std::io::stdin().lock();
        let mut n: u64 = 0;
        let mut audio_pos: usize = 0; // in sample frames
        let ts = |i: u64| -> i64 { ((i as u128 * 10_000_000u128 + fps as u128 / 2) / fps as u128) as i64 };

        let write_audio_until = |writer: &IMFSinkWriter, audio_pos: &mut usize, until_100ns: i64| -> Result<()> {
            if let (Some(wav), Some(s)) = (&wav, astream) {
                let block = wav.channels as usize * 2;
                let total = wav.data.len() / block;
                let until = ((until_100ns as i128 * wav.rate as i128) / 10_000_000) as usize;
                let until = until.min(total);
                while *audio_pos < until {
                    let chunk = (until - *audio_pos).min(4800);
                    let bytes = &wav.data[*audio_pos * block..(*audio_pos + chunk) * block];
                    let buf = MFCreateMemoryBuffer(bytes.len() as u32)?;
                    let mut p = std::ptr::null_mut();
                    buf.Lock(&mut p, None, None)?;
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
                    buf.Unlock()?;
                    buf.SetCurrentLength(bytes.len() as u32)?;
                    let sample = MFCreateSample()?;
                    sample.AddBuffer(&buf)?;
                    sample.SetSampleTime((*audio_pos as i64 * 10_000_000) / wav.rate as i64)?;
                    sample.SetSampleDuration((chunk as i64 * 10_000_000) / wav.rate as i64)?;
                    writer.WriteSample(s, &sample)?;
                    *audio_pos += chunk;
                }
            }
            Ok(())
        };

        loop {
            if stdin.read_exact(&mut frame).is_err() {
                break;
            }
            let buf = MFCreateMemoryBuffer(frame_bytes as u32)?;
            let mut p = std::ptr::null_mut();
            buf.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(frame.as_ptr(), p, frame_bytes);
            buf.Unlock()?;
            buf.SetCurrentLength(frame_bytes as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buf)?;
            sample.SetSampleTime(ts(n))?;
            sample.SetSampleDuration(ts(n + 1) - ts(n))?;
            writer.WriteSample(vs, &sample)?;
            n += 1;
            write_audio_until(&writer, &mut audio_pos, ts(n))?;
            if n % 300 == 0 {
                eprintln!("mfenc: {n} frames");
            }
        }
        writer.Finalize()?;
        MFShutdown()?;
        eprintln!("mfenc: done, {n} frames -> {out}");
    }
    Ok(())
}
