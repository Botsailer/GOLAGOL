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
            if is_cable(&dev) {
                return Err("Select your speakers for Windows playback. VB-CABLE is reserved for the mic.".into());
            }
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

fn is_cable(dev: &cpal::Device) -> bool {
    dev.description().is_ok_and(|d| d.name().contains("VB-Audio Virtual Cable"))
}

fn cable() -> Option<cpal::Device> {
    cpal::default_host().output_devices().ok()?.find(|d| {
        is_cable(d) && d.default_output_config().is_ok_and(|c| c.channels() <= 2)
    })
}

pub fn ensure_cable(core: &Core) -> bool {
    if cable().is_some() { return true; }
    core.log("Approve VB-CABLE setup and select Install Driver.");
    use std::os::windows::process::CommandExt;
    let result = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", include_str!("install_audio.ps1")])
        .creation_flags(crate::core::NO_WINDOW).status();
    if result.is_ok_and(|r| r.success()) && cable().is_some() { return true; }
    core.log("VB-CABLE unavailable. Check setup or restart Windows before enabling the phone mic.");
    false
}

pub fn phone_mic(mut socket: std::net::TcpStream, session: &str, active: impl Fn() -> bool)
    -> Result<(), Box<dyn std::error::Error>> {
    use std::io::{Read, Write};
    let dev = cable().ok_or("VB-CABLE missing")?;
    let config = dev.default_output_config()?;
    let channels = config.channels() as usize;
    let rate = config.sample_rate();
    let (tx, rx) = mpsc::sync_channel::<[u8; 960]>(6);
    let mut block = [0u8; 960];
    let mut pos = block.len();
    let mut phase = 0u32;
    let mut sample = 0f32;
    let stream = dev.build_output_stream::<f32, _, _>(config.config(), move |out, _| {
        for frame in out.chunks_mut(channels) {
            phase += 48000;
            while phase >= rate {
                phase -= rate;
                if pos == block.len() {
                    let Ok(next) = rx.try_recv() else { sample = 0.; break };
                    block = next;
                    pos = 0;
                }
                sample = i16::from_le_bytes([block[pos], block[pos+1]]) as f32 / 32768.;
                pos += 2;
            }
            frame.fill(sample);
        }
    }, |e| eprintln!("mic: {e}"), None)?;
    stream.play()?;
    socket.write_all(session.as_bytes())?;
    while active() {
        let mut pcm = [0u8; 960];
        socket.read_exact(&mut pcm)?;
        if !active() { break; }
        if let Err(mpsc::TrySendError::Disconnected(_)) = tx.try_send(pcm) { break; }
    }
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "requires a Windows VB-CABLE device"]
fn cable_silence() {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut sender = std::net::TcpStream::connect(l.local_addr().unwrap()).unwrap();
    let socket = l.accept().unwrap().0;
    let t = std::thread::spawn(move || {
        let mut proof = [0; 4];
        sender.read_exact(&mut proof).unwrap();
        assert_eq!(&proof, b"test");
        sender.write_all(&[0; 960]).unwrap();
    });
    let calls = std::cell::Cell::new(0);
    phone_mic(socket, "test", || {
        calls.set(calls.get()+1);
        calls.get() <= 2
    }).unwrap();
    t.join().unwrap();
}
