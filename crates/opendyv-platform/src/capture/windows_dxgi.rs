//! Desktop Duplication for unrotated Windows monitors. The capture worker owns all COM objects.
use super::{DisplayInfo, PlatformError};
use windows::{
    Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::*,
            Dxgi::{Common::*, *},
        },
    },
    core::Interface,
};

pub(super) struct Duplication {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    output: IDXGIOutputDuplication,
    staging: Option<ID3D11Texture2D>,
    pub(super) display: DisplayInfo,
}

impl Duplication {
    pub(super) fn open(display: &DisplayInfo) -> Option<Self> {
        // SAFETY: enumerated adapters/outputs stay alive through device and duplication creation.
        unsafe {
            let factory = CreateDXGIFactory1::<IDXGIFactory1>().ok()?;
            for i in 0.. {
                let adapter = factory.EnumAdapters1(i).ok()?.cast::<IDXGIAdapter>().ok()?;
                for j in 0.. {
                    let Ok(output) = adapter.EnumOutputs(j) else { break };
                    let Ok(desc) = output.GetDesc() else { continue };
                    if desc.Monitor.0 as usize as u32 != display.id {
                        continue;
                    }
                    let r = desc.DesktopCoordinates;
                    if desc.Rotation != DXGI_MODE_ROTATION_IDENTITY
                        || (r.left, r.top) != (display.x, display.y)
                        || ((r.right - r.left) as u32, (r.bottom - r.top) as u32) != (display.width, display.height)
                    {
                        return None;
                    }
                    let (mut device, mut context) = (None, None);
                    D3D11CreateDevice(
                        &adapter,
                        D3D_DRIVER_TYPE_UNKNOWN,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        None,
                        D3D11_SDK_VERSION,
                        Some(&mut device),
                        None,
                        Some(&mut context),
                    )
                    .ok()?;
                    let device = device?;
                    let output = output.cast::<IDXGIOutput1>().ok()?.DuplicateOutput(&device).ok()?;
                    return Some(Self { device, context: context?, output, staging: None, display: display.clone() });
                }
            }
        }
        None
    }

    pub(super) fn read(&mut self) -> Result<Option<Vec<u8>>, PlatformError> {
        let mut resource = None;
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let error = |e| PlatformError::Capture(format!("Desktop Duplication: {e}"));
        // SAFETY: valid out parameters. Every successful acquire has one matching release,
        // including the error path in copy_pixels.
        unsafe {
            if let Err(e) = self.output.AcquireNextFrame(0, &mut info, &mut resource) {
                if e.code() == DXGI_ERROR_WAIT_TIMEOUT {
                    return Ok(None);
                }
                return Err(error(e));
            }
            let result = if info.LastPresentTime == 0 && self.staging.is_some() {
                Ok(None)
            } else {
                self.copy_pixels(resource).map(Some)
            };
            self.output.ReleaseFrame().map_err(error)?;
            result
        }
    }

    fn copy_pixels(&mut self, resource: Option<IDXGIResource>) -> Result<Vec<u8>, PlatformError> {
        let error = |e| PlatformError::Capture(format!("D3D11 readback: {e}"));
        let invalid = || PlatformError::Capture("Invalid desktop texture".into());
        // SAFETY: the source texture belongs to the acquired frame. Staging uses the same
        // dimensions and format. Mapped rows are read only until the matching Unmap.
        unsafe {
            let texture = resource.ok_or_else(invalid)?.cast::<ID3D11Texture2D>().map_err(error)?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            texture.GetDesc(&mut desc);
            if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM
                || (desc.Width, desc.Height) != (self.display.width, self.display.height)
            {
                return Err(invalid());
            }
            if self.staging.is_none() {
                desc.Usage = D3D11_USAGE_STAGING;
                desc.BindFlags = 0;
                desc.MiscFlags = 0;
                desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                self.device.CreateTexture2D(&desc, None, Some(&mut self.staging)).map_err(error)?;
            }
            let staging = self.staging.as_ref().ok_or_else(invalid)?;
            let width = desc.Width as usize * 4;
            let mut rgba = vec![0; width * desc.Height as usize];
            self.context.CopyResource(staging, &texture);
            let mut data = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut data)).map_err(error)?;
            if data.pData.is_null() || (data.RowPitch as usize) < width {
                self.context.Unmap(staging, 0);
                return Err(invalid());
            }
            for (i, row) in rgba.chunks_exact_mut(width).enumerate() {
                let ptr = data.pData.cast::<u8>().add(i * data.RowPitch as usize);
                row.copy_from_slice(std::slice::from_raw_parts(ptr, width));
            }
            self.context.Unmap(staging, 0);
            for pixel in rgba.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
            Ok(rgba)
        }
    }
}
