// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Converts the `windows` types of Slint and wgpu-hal into those of `skia_safe::gpu::d3d`,
//! which come from the version of the `windows` crate that `skia-safe` depends on.

use skia_safe::gpu::d3d;

/// Hands the reference of `interface` over to the `skia-safe` interface type `T`.
///
/// # Safety
/// The COM object behind `interface` must implement `T`.
pub(crate) unsafe fn interface<T: skia_windows_core::Interface>(
    interface: impl windows_core::Interface,
) -> T {
    unsafe { T::from_raw(interface.into_raw()) }
}

pub(crate) fn resource_states(
    states: windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATES,
) -> d3d::D3D12_RESOURCE_STATES {
    d3d::D3D12_RESOURCE_STATES(states.0)
}

pub(crate) fn dxgi_format(
    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
) -> d3d::DXGI_FORMAT {
    d3d::DXGI_FORMAT(format.0)
}
