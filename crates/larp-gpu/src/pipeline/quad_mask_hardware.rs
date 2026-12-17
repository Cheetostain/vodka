//! Draws with `quad_mask_ps` on the real GPU and reads the depth back: every pixel the mask
//! keeps has its draw's depth, every other pixel the clear value. Both forms of the stage, with
//! the host's zero and without, after a vertex and after a mesh stage.
//! `cargo test -p larp-gpu --lib quad_mask_hardware -- --ignored --nocapture`

use std::mem::ManuallyDrop;
use windows::Win32::Foundation::{CloseHandle, RECT};
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::core::Interface;

const SIZE: u32 = 1024;
const TILE: u32 = 16;
const TILES: u32 = SIZE / TILE;

#[repr(C, align(8))]
struct Sub<T>(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE, T);

#[repr(C)]
struct Stream {
    root: Sub<*mut core::ffi::c_void>,
    first: Sub<D3D12_SHADER_BYTECODE>,
    ps: Sub<D3D12_SHADER_BYTECODE>,
    raster: Sub<D3D12_RASTERIZER_DESC>,
    depth: Sub<D3D12_DEPTH_STENCIL_DESC>,
    dsv: Sub<DXGI_FORMAT>,
    topology: Sub<D3D12_PRIMITIVE_TOPOLOGY_TYPE>,
}

fn code(b: &[u8]) -> D3D12_SHADER_BYTECODE {
    D3D12_SHADER_BYTECODE { pShaderBytecode: b.as_ptr().cast(), BytecodeLength: b.len() }
}

/// The pipeline of `first` and its quad mask stage, with the stage's count of user-data dwords.
/// SAFETY: `device` is live.
unsafe fn pipeline(device: &ID3D12Device2, mesh: bool, first: &[u8], zeroed: bool) -> (ID3D12RootSignature, ID3D12PipelineState, u32) {
    larp_shader::emit::set_host_nvidia(zeroed);
    let host = larp_shader::emit::quad_mask_ps(first).unwrap();
    let dwords = host.user_data.len() as u32;
    assert_eq!(dwords, 1 + u32::from(zeroed));
    let constants = |register, count, visibility| D3D12_ROOT_PARAMETER {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
        Anonymous: D3D12_ROOT_PARAMETER_0 {
            Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: register, RegisterSpace: 0, Num32BitValues: count },
        },
        ShaderVisibility: visibility,
    };
    let first_visibility = if mesh { D3D12_SHADER_VISIBILITY_MESH } else { D3D12_SHADER_VISIBILITY_VERTEX };
    let params = [constants(0, dwords, D3D12_SHADER_VISIBILITY_PIXEL), constants(1, 1, first_visibility)];
    let desc = D3D12_ROOT_SIGNATURE_DESC {
        NumParameters: params.len() as u32,
        pParameters: params.as_ptr(),
        ..Default::default()
    };
    // SAFETY: every pointer names a local that outlives the calls.
    unsafe {
        let mut blob = None;
        D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None).unwrap();
        let blob = blob.unwrap();
        let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes).unwrap();
        let kind = if mesh { D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS } else { D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS };
        let mut stream = Stream {
            root: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, root.as_raw()),
            first: Sub(kind, code(first)),
            ps: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, code(&host.dxil)),
            raster: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER, D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID, CullMode: D3D12_CULL_MODE_NONE, ..Default::default()
            }),
            depth: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL, D3D12_DEPTH_STENCIL_DESC {
                DepthEnable: true.into(), DepthWriteMask: D3D12_DEPTH_WRITE_MASK_ALL, DepthFunc: D3D12_COMPARISON_FUNC_ALWAYS,
                ..Default::default()
            }),
            dsv: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL_FORMAT, DXGI_FORMAT_D32_FLOAT),
            topology: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY, D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE),
        };
        let desc = D3D12_PIPELINE_STATE_STREAM_DESC {
            SizeInBytes: size_of::<Stream>(),
            pPipelineStateSubobjectStream: (&raw mut stream).cast(),
        };
        let pso = device.CreatePipelineState(&desc).expect("the driver takes the pipeline");
        (root, pso, dwords)
    }
}

#[test]
#[ignore = "requires a D3D12 adapter with mesh shaders"]
fn the_mask_keeps_the_pixels_it_names() {
    let frames: u32 = std::env::var("LARP_TEST_FRAMES").ok().and_then(|v| v.parse().ok()).unwrap_or(16);
    let stages: [(bool, &[u8]); 2] =
        [(false, include_bytes!("quad_mask_hardware/vs.dxil")), (true, include_bytes!("quad_mask_hardware/ms.dxil"))];
    // SAFETY: one thread records one list at a time and waits for it; every object lives to the end.
    unsafe {
        let mut device: Option<ID3D12Device2> = None;
        D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).unwrap();
        let device = device.unwrap();
        let id = device.GetAdapterLuid();
        let factory: windows::Win32::Graphics::Dxgi::IDXGIFactory4 = windows::Win32::Graphics::Dxgi::CreateDXGIFactory1().unwrap();
        let adapter: windows::Win32::Graphics::Dxgi::IDXGIAdapter1 = factory.EnumAdapterByLuid(id).unwrap();
        eprintln!("{}", String::from_utf16_lossy(&adapter.GetDesc1().unwrap().Description).trim_end_matches('\0'));
        let kind = D3D12_COMMAND_LIST_TYPE_DIRECT;
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() }).unwrap();
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind).unwrap();
        let list: ID3D12GraphicsCommandList6 = device.CreateCommandList(0, kind, &allocator, None).unwrap();
        list.Close().unwrap();
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let event = CreateEventW(None, false, false, None).unwrap();

        let texture = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D, Width: u64::from(SIZE), Height: SIZE, DepthOrArraySize: 1, MipLevels: 1,
            Format: DXGI_FORMAT_D32_FLOAT, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, ..Default::default()
        };
        let mut place = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        let mut bytes = 0;
        device.GetCopyableFootprints(&texture, 0, 1, 0, Some(&mut place), None, None, Some(&mut bytes));
        let made = |heap, desc: &D3D12_RESOURCE_DESC, state| {
            let mut out: Option<ID3D12Resource> = None;
            device.CreateCommittedResource(&D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() }, D3D12_HEAP_FLAG_NONE, desc, state, None, &mut out).unwrap();
            out.unwrap()
        };
        let target = made(D3D12_HEAP_TYPE_DEFAULT, &texture, D3D12_RESOURCE_STATE_DEPTH_WRITE);
        let back = made(D3D12_HEAP_TYPE_READBACK, &D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER, Width: bytes, Height: 1, DepthOrArraySize: 1, MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR, ..Default::default()
        }, D3D12_RESOURCE_STATE_COPY_DEST);
        let heap: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_DSV, NumDescriptors: 1, ..Default::default()
        }).unwrap();
        let view = heap.GetCPUDescriptorHandleForHeapStart();
        device.CreateDepthStencilView(&target, None, view);
        let barrier = |before, after| D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Anonymous: D3D12_RESOURCE_BARRIER_0 { Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: std::mem::transmute_copy(&target), Subresource: 0, StateBefore: before, StateAfter: after,
            }) },
            ..Default::default()
        };

        let mut done = 0;
        let mut report = Vec::new();
        for zeroed in [false, true] {
            let pipes: Vec<_> = stages.iter().map(|&(mesh, first)| pipeline(&device, mesh, first, zeroed)).collect();
            // Vertex stage alone, mesh stage alone, and the two in turn.
            for (name, used) in [("vertex", &[0usize][..]), ("mesh", &[1]), ("in turn", &[0, 1])] {
                let (mut wrong_pixels, mut wrong_draws) = (0u64, 0u64);
                for frame in 0..frames {
                    // (a permutation of the tiles' masks that differs from frame to frame)
                    let mask = |tile: u32| (tile.wrapping_mul(2_654_435_761).rotate_left(frame) ^ (tile >> 4) ^ frame) & 15;
                    let depth = |tile: u32| (tile + 1) as f32 / (TILES * TILES + 1) as f32;
                    allocator.Reset().unwrap();
                    list.Reset(&allocator, None).unwrap();
                    list.ClearDepthStencilView(view, D3D12_CLEAR_FLAG_DEPTH, 0.0, 0, None);
                    list.OMSetRenderTargets(0, None, false, Some(&view));
                    list.RSSetViewports(&[D3D12_VIEWPORT { Width: SIZE as f32, Height: SIZE as f32, MaxDepth: 1.0, ..Default::default() }]);
                    list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                    let mut bound = usize::MAX;
                    for tile in 0..TILES * TILES {
                        let pick = used[tile as usize % used.len()];
                        let (root, pso, dwords) = &pipes[pick];
                        if bound != pick {
                            list.SetGraphicsRootSignature(root);
                            list.SetPipelineState(pso);
                            bound = pick;
                        }
                        let (x, y) = ((tile % TILES * TILE) as i32, (tile / TILES * TILE) as i32);
                        list.RSSetScissorRects(&[RECT { left: x, top: y, right: x + TILE as i32, bottom: y + TILE as i32 }]);
                        list.SetGraphicsRoot32BitConstants(0, *dwords, [mask(tile), 0].as_ptr().cast(), 0);
                        list.SetGraphicsRoot32BitConstant(1, depth(tile).to_bits(), 0);
                        if stages[pick].0 { list.DispatchMesh(1, 1, 1) } else { list.DrawInstanced(3, 1, 0, 0) }
                    }
                    list.ResourceBarrier(&[barrier(D3D12_RESOURCE_STATE_DEPTH_WRITE, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                    let to = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: std::mem::transmute_copy(&back), Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: place },
                    };
                    let from = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: std::mem::transmute_copy(&target), Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                    };
                    list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
                    list.ResourceBarrier(&[barrier(D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_DEPTH_WRITE)]);
                    list.Close().unwrap();
                    queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
                    done += 1;
                    queue.Signal(&fence, done).unwrap();
                    fence.SetEventOnCompletion(done, event).unwrap();
                    WaitForSingleObject(event, INFINITE);
                    device.GetDeviceRemovedReason().unwrap();

                    let mut data = std::ptr::null_mut();
                    back.Map(0, None, Some(&mut data)).unwrap();
                    let row = place.Footprint.RowPitch as usize / 4;
                    let pixels = std::slice::from_raw_parts(data.cast::<f32>(), row * SIZE as usize);
                    for tile in 0..TILES * TILES {
                        let mut wrong = 0;
                        for p in 0..TILE * TILE {
                            let (x, y) = (tile % TILES * TILE + p % TILE, tile / TILES * TILE + p / TILE);
                            let kept = mask(tile) >> ((x & 1) | (y & 1) << 1) & 1 != 0;
                            let got = pixels[y as usize * row + x as usize];
                            wrong += u64::from((got - if kept { depth(tile) } else { 0.0 }).abs() > 1e-6);
                        }
                        wrong_pixels += wrong;
                        wrong_draws += u64::from(wrong != 0);
                    }
                    back.Unmap(0, None);
                }
                eprintln!("{} {name:8} {} draws: {wrong_draws} wrong, {wrong_pixels} pixels", if zeroed { "zero   " } else { "literal" }, frames * TILES * TILES);
                report.push((zeroed, wrong_draws));
            }
        }
        CloseHandle(event).unwrap();
        // The literal row is what the driver may answer stale: reported above, not required to be right.
        assert!(report.iter().all(|&(zeroed, wrong)| !zeroed || wrong == 0), "{report:?}");
    }
}
