use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use tracing::{info, warn};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_WRITE, D3D11_MAP_WRITE_DISCARD,
    D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DYNAMIC, ID3D11ShaderResourceView,
    ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFAttributes, IMFMediaSource, IMFSourceReader, MF_API_VERSION,
    MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE,
    MF_MT_SUBTYPE, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MFCreateAttributes, MFCreateMediaType, MFCreateSourceReaderFromMediaSource, MFEnumDeviceSources,
    MFMediaType_Video, MFShutdown, MFStartup, MFVideoFormat_RGB32,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use zlive_gpu::GpuContext;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebcamInfo {
    pub device_id: String,
    pub label: String,
}

/// Enumerates connected Windows video capture devices (webcams / capture cards) via Media Foundation.
pub fn enumerate_webcams() -> Vec<WebcamInfo> {
    let mut out = Vec::new();
    // SAFETY: Standard Win32 COM + Media Foundation device enumeration.
    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let mf_ok = MFStartup(MF_API_VERSION, 0).is_ok();
        if mf_ok {
            let mut attrs: Option<IMFAttributes> = None;
            if MFCreateAttributes(&mut attrs, 1).is_ok()
                && let Some(a) = attrs
                && a.SetGUID(
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
                )
                .is_ok()
            {
                let mut devices_ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
                let mut count: u32 = 0;
                if MFEnumDeviceSources(&a, &mut devices_ptr, &mut count).is_ok()
                    && !devices_ptr.is_null()
                {
                    let slice = std::slice::from_raw_parts(devices_ptr, count as usize);
                    for (idx, dev_opt) in slice.iter().enumerate() {
                        if let Some(dev) = dev_opt {
                            let label = read_mf_string(dev, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)
                                .unwrap_or_else(|| format!("Cámara {}", idx + 1));
                            let device_id = read_mf_string(
                                dev,
                                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
                            )
                            .unwrap_or_else(|| label.clone());
                            out.push(WebcamInfo { device_id, label });
                        }
                    }
                    CoTaskMemFree(Some(devices_ptr as *const _));
                }
            }
            let _ = MFShutdown();
        }
        if com_ok {
            CoUninitialize();
        }
    }
    out
}

unsafe fn read_mf_string(
    dev: &IMFActivate,
    key: &windows::core::GUID,
) -> Option<String> {
    unsafe {
        let Ok(mut len) = dev.GetStringLength(key) else {
            return None;
        };
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u16; len as usize + 1];
        if dev.GetString(key, &mut buf, Some(&mut len)).is_ok() {
            let trimmed = buf
                .iter()
                .position(|&c| c == 0)
                .map(|p| &buf[..p])
                .unwrap_or(&buf);
            let s = String::from_utf16_lossy(trimmed).trim().to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
        None
    }
}

struct LatestWebcamFrame {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
    seq: u64,
}

/// Live Windows Media Foundation webcam capture feeding a dynamic DX11 BGRA texture.
pub struct WebcamCapture {
    mirror_x: Arc<AtomicBool>,
    latest: Arc<Mutex<LatestWebcamFrame>>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    gpu_tex: Option<(u32, u32, ID3D11Texture2D, ID3D11ShaderResourceView)>,
    uploaded_seq: u64,
}

impl WebcamCapture {
    pub fn start(device_id: String, mirror_x: bool) -> Result<Self> {
        let mirror_flag = Arc::new(AtomicBool::new(mirror_x));
        let latest = Arc::new(Mutex::new(LatestWebcamFrame {
            width: 0,
            height: 0,
            bgra: Vec::new(),
            seq: 0,
        }));
        let stop = Arc::new(AtomicBool::new(false));

        let mirror_bg = Arc::clone(&mirror_flag);
        let latest_bg = Arc::clone(&latest);
        let stop_bg = Arc::clone(&stop);

        let join = thread::Builder::new()
            .name("zlive-webcam".to_string())
            .spawn(move || {
                if let Err(err) = webcam_thread_loop(&device_id, mirror_bg, latest_bg, stop_bg) {
                    warn!("Webcam capture thread stopped: {err:#}");
                }
            })
            .context("spawning zlive-webcam thread")?;

        Ok(Self {
            mirror_x: mirror_flag,
            latest,
            stop,
            join: Some(join),
            gpu_tex: None,
            uploaded_seq: 0,
        })
    }

    pub fn set_mirror_x(&self, mirror: bool) {
        self.mirror_x.store(mirror, Ordering::Relaxed);
    }

    pub fn poll_latest_frame(&mut self, gpu: &GpuContext) {
        let (w, h, seq, bytes) = {
            let Ok(g) = self.latest.lock() else {
                return;
            };
            if g.seq == self.uploaded_seq || g.width == 0 || g.height == 0 || g.bgra.is_empty() {
                return;
            }
            (g.width, g.height, g.seq, g.bgra.clone())
        };

        let needs_recreate = self
            .gpu_tex
            .as_ref()
            .is_none_or(|(tw, th, _, _)| *tw != w || *th != h);
        if needs_recreate {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                MiscFlags: 0,
            };
            // SAFETY: Creates a dynamic BGRA texture + SRV on our valid D3D11 device.
            unsafe {
                let mut tex_opt: Option<ID3D11Texture2D> = None;
                if gpu.device().CreateTexture2D(&desc, None, Some(&mut tex_opt)).is_ok()
                    && let Some(tex) = tex_opt
                {
                    let mut srv_opt: Option<ID3D11ShaderResourceView> = None;
                    if gpu
                        .device()
                        .CreateShaderResourceView(&tex, None, Some(&mut srv_opt))
                        .is_ok()
                        && let Some(srv) = srv_opt
                    {
                        self.gpu_tex = Some((w, h, tex, srv));
                    }
                }
            }
        }

        if let Some((_, _, tex, _)) = &self.gpu_tex {
            // SAFETY: Maps the dynamic texture with WRITE_DISCARD and copies row-by-row BGRA bytes.
            unsafe {
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                if gpu
                    .context()
                    .Map(tex, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
                    .is_ok()
                {
                    let src_stride = (w * 4) as usize;
                    let dst_stride = mapped.RowPitch as usize;
                    let dst_base = mapped.pData as *mut u8;
                    for row in 0..h as usize {
                        std::ptr::copy_nonoverlapping(
                            bytes.as_ptr().add(row * src_stride),
                            dst_base.add(row * dst_stride),
                            src_stride.min(dst_stride),
                        );
                    }
                    gpu.context().Unmap(tex, 0);
                    self.uploaded_seq = seq;
                }
            }
        }
    }

    pub fn latest_srv(&self) -> Option<(&ID3D11ShaderResourceView, [f32; 2])> {
        self.gpu_tex
            .as_ref()
            .map(|(w, h, _, srv)| (srv, [*w as f32, *h as f32]))
    }
}

impl Drop for WebcamCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn webcam_thread_loop(
    target_device_id: &str,
    mirror_x: Arc<AtomicBool>,
    latest: Arc<Mutex<LatestWebcamFrame>>,
    stop: Arc<AtomicBool>,
) -> Result<()> {
    // SAFETY: Standard Win32 COM + Media Foundation IMFSourceReader video capture loop.
    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        MFStartup(MF_API_VERSION, 0).context("MFStartup")?;

        let run_res = (|| -> Result<()> {
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 1)?;
            let attrs = attrs.ok_or_else(|| anyhow!("MFCreateAttributes returned None"))?;
            attrs.SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )?;

            let mut devices_ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut count = 0u32;
            MFEnumDeviceSources(&attrs, &mut devices_ptr, &mut count)?;
            if devices_ptr.is_null() || count == 0 {
                return Err(anyhow!("No webcam devices found"));
            }

            let slice = std::slice::from_raw_parts(devices_ptr, count as usize);
            let mut chosen: Option<IMFActivate> = None;
            for dev in slice.iter().flatten() {
                let sym = read_mf_string(
                    dev,
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
                )
                .unwrap_or_default();
                let name =
                    read_mf_string(dev, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME).unwrap_or_default();
                if sym == target_device_id || name == target_device_id {
                    chosen = Some(dev.clone());
                    break;
                }
            }
            if chosen.is_none() {
                chosen = slice.iter().flatten().next().cloned();
            }
            CoTaskMemFree(Some(devices_ptr as *const _));

            let activate = chosen.ok_or_else(|| anyhow!("No matching webcam found"))?;
            let source: IMFMediaSource = activate.ActivateObject()?;

            let mut reader_attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut reader_attrs, 1)?;
            let reader_attrs = reader_attrs.ok_or_else(|| anyhow!("reader attrs None"))?;
            let _ = reader_attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);

            let reader: IMFSourceReader =
                MFCreateSourceReaderFromMediaSource(&source, &reader_attrs)?;

            let media_type = MFCreateMediaType()?;
            media_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            media_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            reader.SetCurrentMediaType(
                MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                None,
                &media_type,
            )?;

            let actual_type =
                reader.GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)?;
            let packed_size = actual_type.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let width = (packed_size >> 32) as u32;
            let height = (packed_size & 0xFFFF_FFFF) as u32;
            info!(width, height, "Started Media Foundation webcam capture");

            let mut seq = 0u64;
            let mut scratch = vec![0u8; (width * height * 4) as usize];

            while !stop.load(Ordering::Relaxed) {
                let mut stream_idx = 0u32;
                let mut flags = 0u32;
                let mut ts = 0i64;
                let mut sample_opt = None;
                let hr = reader.ReadSample(
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                    0,
                    Some(&mut stream_idx),
                    Some(&mut flags),
                    Some(&mut ts),
                    Some(&mut sample_opt),
                );
                if hr.is_err() {
                    thread::sleep(Duration::from_millis(16));
                    continue;
                }
                let Some(sample) = sample_opt else {
                    continue;
                };
                let Ok(buf) = sample.ConvertToContiguousBuffer() else {
                    continue;
                };
                let mut data_ptr: *mut u8 = std::ptr::null_mut();
                let mut cur_len = 0u32;
                if buf.Lock(&mut data_ptr, None, Some(&mut cur_len)).is_ok()
                    && !data_ptr.is_null()
                {
                    let expected = (width * height * 4) as usize;
                    if (cur_len as usize) >= expected {
                        let src = std::slice::from_raw_parts(data_ptr, expected);
                        let do_mirror = mirror_x.load(Ordering::Relaxed);
                        let row_bytes = (width * 4) as usize;
                        for y in 0..height as usize {
                            let src_row = &src[y * row_bytes..(y + 1) * row_bytes];
                            let dst_row = &mut scratch[y * row_bytes..(y + 1) * row_bytes];
                            if do_mirror {
                                for x in 0..width as usize {
                                    let sx = (width as usize - 1 - x) * 4;
                                    let dx = x * 4;
                                    dst_row[dx] = src_row[sx];
                                    dst_row[dx + 1] = src_row[sx + 1];
                                    dst_row[dx + 2] = src_row[sx + 2];
                                    dst_row[dx + 3] = 255;
                                }
                            } else {
                                dst_row.copy_from_slice(src_row);
                                for px in dst_row.as_chunks_mut::<4>().0 {
                                    px[3] = 255;
                                }
                            }
                        }
                        seq += 1;
                        if let Ok(mut g) = latest.lock() {
                            g.width = width;
                            g.height = height;
                            g.bgra.clear();
                            g.bgra.extend_from_slice(&scratch);
                            g.seq = seq;
                        }
                    }
                    let _ = buf.Unlock();
                }
            }

            let _ = source.Shutdown();
            Ok(())
        })();

        let _ = MFShutdown();
        if com_ok {
            CoUninitialize();
        }
        run_res
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerate_webcams_does_not_panic_even_without_cameras() {
        let cams = enumerate_webcams();
        // Succeeds cleanly whether 0 or N webcams are attached.
        assert!(cams.len() < 64);
    }
}
