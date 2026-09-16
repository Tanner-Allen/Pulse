//! Decode a captured stream dump with the same symphonia setup the player
//! uses, to tell a codec problem apart from a live-plumbing problem.
//!
//! This is how the AAC failure was pinned down: the live path only ever
//! showed a timeout, while running the identical decode over a saved dump
//! reported "end of stream" from the format reader, which pointed straight at
//! ADTS sync handling rather than at threading or buffering.
//!
//! Usage: `cargo run -p pulse-core --example decode_file -- <file> [mp3|aac]`

use std::fs::File;

use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::codecs::CodecParameters;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::default::formats::{AdtsReader, MpaReader};

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("usage: decode_file <file> [mp3|aac]");
    let kind = args.next().unwrap_or_else(|| "aac".to_string());

    let file = File::open(&path).expect("open dump");
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let options = FormatOptions::default();

    let format: Result<Box<dyn FormatReader>, _> = match kind.as_str() {
        "mp3" => MpaReader::try_new(mss, options).map(|r| Box::new(r) as Box<dyn FormatReader>),
        _ => AdtsReader::try_new(mss, options).map(|r| Box::new(r) as Box<dyn FormatReader>),
    };
    let mut format = match format {
        Ok(f) => f,
        Err(e) => {
            println!("READER FAILED: {e}");
            return;
        }
    };
    println!("reader ok ({kind})");

    let track = format.first_track(TrackType::Audio).expect("an audio track");
    let track_id = track.id;
    let Some(CodecParameters::Audio(params)) = track.codec_params.clone() else {
        println!("track has no audio codec parameters");
        return;
    };
    println!(
        "track: codec={:?} rate={:?} channels={:?}",
        params.codec, params.sample_rate, params.channels
    );

    let mut decoder = match symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
    {
        Ok(d) => d,
        Err(e) => {
            println!("NO DECODER: {e}");
            return;
        }
    };

    let (mut ok, mut errors, mut samples) = (0u32, 0u32, 0usize);
    let mut first_error = String::new();
    for _ in 0..400 {
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(e) => {
                println!("end of packets: {e}");
                break;
            }
        };
        if packet.track_id != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(buffer) => {
                ok += 1;
                samples += buffer.samples_interleaved();
            }
            Err(e) => {
                errors += 1;
                if first_error.is_empty() {
                    first_error = e.to_string();
                }
            }
        }
    }
    println!("decoded {ok} packets ({samples} samples), {errors} errors");
    if !first_error.is_empty() {
        println!("first error: {first_error}");
    }
    println!(
        "verdict: {}",
        if ok > 0 { "CODEC WORKS" } else { "CODEC CANNOT DECODE THIS" }
    );
}
