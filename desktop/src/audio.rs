//! PC sound -> phone: WASAPI loopback of the default output device, sent as 16-bit stereo PCM
//! in ~10 ms chunks.

use crate::core::{AudioHandle, Core};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::{Arc, mpsc};

pub fn start(core: Arc<Core>) -> Result<(AudioHandle, u32), String> {
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let (ready_tx, ready_rx) = mpsc::channel::<Result<u32, String>>();
    // cpal streams must stay on the thread that created them.
    std::thread::spawn(move || {
        let run = || -> Result<(cpal::Stream, u32), String> {
            let host = cpal::default_host();
            let dev = host.default_output_device().ok_or("no audio output device")?;
            let sc = dev.default_output_config().map_err(|e| e.to_string())?;
            let rate = sc.sample_rate();
            let ch = sc.channels().max(1) as usize;
            let fmt = sc.sample_format();
            let cfg: cpal::StreamConfig = sc.config();
            let chunk = (rate as usize / 100) * 2; // 10 ms of stereo samples
            let err = |e: cpal::Error| eprintln!("audio: {e}");
            macro_rules! build {
                ($t:ty, $conv:expr) => {{
                    let core = core.clone();
                    let mut buf: Vec<i16> = Vec::with_capacity(chunk * 2);
                    dev.build_input_stream::<$t, _, _>(cfg, move |data: &[$t], _| {
                        for frame in data.chunks(ch) {
                            let l = $conv(frame[0]);
                            let r = $conv(*frame.get(1).unwrap_or(&frame[0]));
                            buf.push(l);
                            buf.push(r);
                        }
                        if buf.len() >= chunk {
                            let bytes: Vec<u8> = buf.iter().flat_map(|s| s.to_le_bytes()).collect();
                            core.send_packet(2, &bytes);
                            buf.clear();
                        }
                    }, err, None)
                }};
            }
            let stream = match fmt {
                cpal::SampleFormat::F32 => build!(f32, |x: f32| (x.clamp(-1.0, 1.0) * 32767.0) as i16),
                cpal::SampleFormat::I16 => build!(i16, |x: i16| x),
                cpal::SampleFormat::I32 => build!(i32, |x: i32| (x >> 16) as i16),
                other => return Err(format!("unsupported sample format {other:?}")),
            }.map_err(|e| e.to_string())?;
            stream.play().map_err(|e| e.to_string())?;
            Ok((stream, rate))
        };
        match run() {
            Ok((stream, rate)) => {
                let _ = ready_tx.send(Ok(rate));
                let _ = stop_rx.recv();
                drop(stream);
            }
            Err(e) => {
                let _ = ready_tx.send(Err(e));
            }
        }
    });
    let rate = ready_rx.recv().map_err(|e| e.to_string())??;
    Ok((AudioHandle { stop: stop_tx }, rate))
}
