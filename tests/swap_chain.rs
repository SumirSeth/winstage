//! Frames read back from a D3D11 swap chain, without a window: drawn by the
//! CPU and meant for composition.
#![cfg(windows)]
use windows::{
    Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_WARP,
            Direct3D11::*,
            Dxgi::{Common::*, *},
        },
    },
    core::Interface,
};
use winstage::{Frame, SwapChainAlpha};

fn device() -> (ID3D11Device, ID3D11DeviceContext) {
    let (mut device, mut context) = (None, None);
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_WARP,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .unwrap();
    }
    (device.unwrap(), context.unwrap())
}

fn swap_chain(
    device: &ID3D11Device,
    [width, height]: [u32; 2],
    format: DXGI_FORMAT,
) -> IDXGISwapChain1 {
    let description = DXGI_SWAP_CHAIN_DESC1 {
        Width: width,
        Height: height,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
        AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
        ..Default::default()
    };
    unsafe {
        let factory: IDXGIFactory2 = CreateDXGIFactory1().unwrap();
        factory
            .CreateSwapChainForComposition(device, &description, None)
            .unwrap()
    }
}

#[test]
fn every_pixel_comes_back_at_odd_sizes_in_both_orders() {
    let (device, context) = device();
    for format in [DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM] {
        for size in [[1, 1], [7, 5], [33, 17], [641, 3], [255, 129]] {
            let chain = swap_chain(&device, size, format);
            let [width, height] = size;
            // Blue, green, red and alpha differ in every pixel and row.
            let bgra: Vec<[u8; 4]> = (0..height)
                .flat_map(|y| {
                    (0..width).map(move |x| [x as u8, y as u8, (x + 3 * y) as u8 ^ 0x55, 0xff])
                })
                .collect();
            let mut stored = bgra.clone();
            if format == DXGI_FORMAT_R8G8B8A8_UNORM {
                stored.iter_mut().for_each(|pixel| pixel.swap(0, 2));
            }
            let frame = unsafe {
                let buffer: ID3D11Texture2D = chain.GetBuffer(0).unwrap();
                let pixels = stored.as_ptr().cast();
                context.UpdateSubresource(&buffer, 0, None, pixels, width * 4, 0);
                Frame::from_swap_chain(chain.as_raw(), [120.0; 2], SwapChainAlpha::Premultiplied)
                    .unwrap()
            };
            assert_eq!((frame.size(), frame.dpi()), (size, [120.0; 2]));
            assert_eq!(frame.bgra(), bgra.as_flattened(), "{size:?} {format:?}");
        }
    }
}

#[test]
fn a_wrong_pointer_or_format_is_an_error() {
    let (device, _) = device();
    let read = |pointer| {
        unsafe { Frame::from_swap_chain(pointer, [96.0; 2], SwapChainAlpha::Opaque) }
            .unwrap_err()
            .to_string()
    };
    assert!(read(std::ptr::null_mut()).contains("null"));
    assert!(read(device.as_raw()).contains("not a DXGI swap chain"));
    let deep = swap_chain(&device, [4, 4], DXGI_FORMAT_R16G16B16A16_FLOAT);
    assert!(read(deep.as_raw()).contains("BGRA8 or RGBA8"));
    let target = unsafe { Frame::from_d2d(deep.as_raw()) }.unwrap_err();
    assert!(
        target.to_string().contains("not a Direct2D render target"),
        "{target}"
    );
}
