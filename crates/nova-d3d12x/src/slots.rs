//! The slots of each table the title uses: byte offset, method, and whether the nova must write it for the menu.
//! The device and list tables begin like the PC's (IUnknown 0x00-0x10, ID3D12Object 0x18-0x30, then the
//! interface's methods in PC order); the console's methods follow. Offsets as the title calls them (runs of the
//! VIctory layer, which logs every slot it lacks, so the lists below are the ones the title reaches).

/// (byte offset, method).
pub type Slot = (usize, &'static str);

/// ID3D12Device (the title creates it as Device11) and the console's additions.
pub const DEVICE: &[Slot] = &[
    (0x00, "QueryInterface"),
    (0x38, "GetNodeCount"),
    (0x40, "CreateCommandQueue"),
    (0x48, "CreateCommandAllocator"),
    (0x50, "CreateGraphicsPipelineState"),
    (0x58, "CreateComputePipelineState"),
    (0x60, "CreateCommandList"),
    (0x68, "CheckFeatureSupport"),
    (0x70, "CreateDescriptorHeap"),
    (0x78, "GetDescriptorHandleIncrementSize"),
    (0x80, "CreateRootSignature"),
    (0x88, "CreateConstantBufferView"),
    (0x90, "CreateShaderResourceView"),
    (0x98, "CreateUnorderedAccessView"),
    (0xa0, "CreateRenderTargetView"),
    (0xa8, "CreateDepthStencilView"),
    (0xb0, "CreateSampler"),
    (0xb8, "CopyDescriptors"),
    (0xc0, "CopyDescriptorsSimple"),
    (0xc8, "GetResourceAllocationInfo"),
    (0xd0, "GetCustomHeapProperties"),
    (0xd8, "CreateCommittedResource"),
    (0xe0, "CreateHeap"),
    (0xe8, "CreatePlacedResource"),
    (0x120, "CreateFence"),
    (0x128, "GetDeviceRemovedReason"),
    (0x130, "GetCopyableFootprints"),
    (0x138, "CreateQueryHeap"),
    (0x148, "CreateCommandSignature"),
    (0x180, "CreateCommandQueueX"),
    (0x1c8, "(console pipeline call, unknown)"),
    (0x1e8, "CreateSamplerX"),
    (0x1f0, "CreateComputePipelineStateX"),
    (0x218, "(console pipeline call, unknown)"),
    (0x228, "(debug error filter)"),
    (0x230, "CreatePlacedShaderResourceViewX"),
    (0x238, "CreatePlacedUnorderedAccessViewX"),
    (0x248, "CreateCommandListX"),
    (0x250, "RegisterPagePoolX"),
    (0x258, "UnregisterPagePoolX"),
    (0x260, "CreateCommittedResourceX"),
    (0x270, "SetFrameIntervalX"),
    (0x278, "ScheduleFrameEventX"),
    (0x280, "WaitFrameEventX"),
    (0x288, "GetFrameStatisticsX"),
    (0x2b0, "CreatePipelineState (stream)"),
    (0x360, "GetResourceAllocationInfo2"),
    (0x3f8, "CreateCommittedResource3"),
    (0x428, "CreatePlacedResourceX (at an address)"),
];

/// ID3D12GraphicsCommandList up to the console's List6, offsets in the older (2020) layout; this title's lists use the
/// newer one, two slots later from slot 59 (0x1d8) on: [`newer`].
pub const LIST: &[Slot] = &[
    (0x00, "QueryInterface"),
    (0x38, "GetDevice"),
    (0x40, "GetType"),
    (0x48, "Close"),
    (0x50, "Reset"),
    (0x60, "DrawInstanced"),
    (0x68, "DrawIndexedInstanced"),
    (0x70, "Dispatch"),
    (0x78, "CopyBufferRegion"),
    (0x80, "CopyTextureRegion"),
    (0x88, "CopyResource"),
    (0x98, "ResolveSubresource"),
    (0xa0, "IASetPrimitiveTopology"),
    (0xa8, "RSSetViewports"),
    (0xb0, "RSSetScissorRects"),
    (0xb8, "OMSetBlendFactor"),
    (0xc0, "OMSetStencilRef"),
    (0xc8, "SetPipelineState"),
    (0xd0, "ResourceBarrier"),
    (0xe0, "BeginQuery"),
    (0xe8, "EndQuery"),
    (0xf0, "ResolveQueryData"),
    (0x100, "SetDescriptorHeaps"),
    (0x108, "SetComputeRootSignature"),
    (0x110, "SetGraphicsRootSignature"),
    (0x118, "SetComputeRootDescriptorTable"),
    (0x120, "SetGraphicsRootDescriptorTable"),
    (0x128, "SetComputeRoot32BitConstant"),
    (0x130, "SetGraphicsRoot32BitConstant"),
    (0x138, "SetComputeRoot32BitConstants"),
    (0x140, "SetGraphicsRoot32BitConstants"),
    (0x148, "SetComputeRootConstantBufferView"),
    (0x150, "SetGraphicsRootConstantBufferView"),
    (0x158, "SetComputeRootShaderResourceView"),
    (0x160, "SetGraphicsRootShaderResourceView"),
    (0x168, "SetComputeRootUnorderedAccessView"),
    (0x170, "SetGraphicsRootUnorderedAccessView"),
    (0x178, "IASetIndexBuffer"),
    (0x180, "IASetVertexBuffers"),
    (0x190, "OMSetRenderTargets"),
    (0x198, "ClearDepthStencilView"),
    (0x1a0, "ClearRenderTargetView"),
    (0x1d8, "ExecuteIndirect (older layout; newer +0x10)"),
    (0x1e0, "CopyMemoryX"),
    (0x220, "OMSetDepthBounds"),
    (0x228, "WriteValue32"),
    (0x230, "WriteValue64"),
    (0x238, "WaitValue32"),
    (0x240, "WaitValue64"),
    (0x248, "(pixel shader depth order)"),
    (0x270, "DispatchX"),
    (0x298, "CopyTextureRegionX"),
    (0x2a0, "CopyResourceX"),
    (0x310, "DispatchMeshX"),
    (0x318, "(driver hint)"),
    (0x3e0, "RSSetShadingRate"),
    (0x3f8, "DispatchMesh"),
    (0x448, "ResetX"),
];

/// A list slot in the newer titles' layout from its older offset (two slots more from 0x1d8 on).
pub const fn newer(offset: usize) -> usize {
    if offset >= 59 * 8 { offset + 0x10 } else { offset }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_are_unique_and_in_order() {
        for t in [DEVICE, LIST] {
            for w in t.windows(2) {
                assert!(w[0].0 < w[1].0, "{:?}", w);
            }
            assert!(t.iter().all(|s| s.0 % 8 == 0 && s.0 / 8 < crate::object::MOST));
        }
        assert_eq!(newer(0x1d8), 0x1e8);
        assert_eq!(newer(0x190), 0x190);
    }
}
