//! Run the installed TinyASR recognizer on little-endian 16 kHz mono PCM clips.
use anyhow::{Context, Result, ensure};
use mercury_native_speech::{Recognizer, wake_command};
use std::{path::Path, time::Instant};

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let model = args
        .next()
        .context("usage: wake_probe MODEL.tzf VAD.onnx LANGUAGE PHRASE CLIP.pcm ...")?;
    let vad = args.next().context("missing Silero VAD model path")?;
    let language = args.next().context("missing TinyASR language code")?;
    let phrase = args.next().context("missing wake phrase")?;
    let now = Instant::now();
    let mut recognizer = Recognizer::load(Path::new(&model), Path::new(&vad))?;
    eprintln!("Model load: {} ms", now.elapsed().as_millis());
    for file in args {
        let bytes = std::fs::read(&file)?;
        ensure!(bytes.len() % 2 == 0, "Odd PCM byte length: {file}");
        let pcm: Vec<_> = bytes
            .chunks_exact(2)
            .map(|s| i16::from_le_bytes([s[0], s[1]]))
            .collect();
        let now = Instant::now();
        let text = recognizer.transcribe(&pcm, &language, || false)?;
        println!(
            "{file}\t{} ms\t{}\t{text}",
            now.elapsed().as_millis(),
            wake_command(&phrase, &text).is_some()
        );
    }
    Ok(())
}
