# Console Contracts Used by Nova

1. **Class per reservation** (`XMemVirtualAlloc`, graphics-memory-overview): GPU protection (`NOACCESS` `0x800`, `READONLY` `0x1000`, `READWRITE` `0x2000`, `EXECUTE` `0x4000`/`0x8000`/`0x10000`), `COHERENT` `0x20000` (onion), `NOCACHE` `0x40000`, `WC` `0x400`, and CPU `NOCACHE` are fixed at reservation time; commit does not change them.
2. **CPU→GPU visibility**: non-coherent memory requires a flush by the title before GPU reads (write-combining barrier + GPU cache flush); in practice, what the GPU sees is what was written before submission.
3. **GPU→CPU visibility**: only after a fence waited on by the title.
4. **CopyPageMappingsX / BatchX** (graphics or DMA queue): modifies only the GPU page tables on the GPU timeline, with the pipeline drained beforehand (unless `NO_HAZARD`) and TLB invalidated afterwards; CPU mappings do not change. Pool registered via `RegisterPagePoolX` (locked pages). Range kinds: incrementing pages, constant page, null, skip.
5. **Resource = address**: `CreatePlacedResourceX` at a title VA; views created directly from a VA (`CreatePlacedShaderResourceViewX`).
6. **Constant buffer**: 16-byte alignment on console (256-byte on PC).
7. **Queues**: single graphics queue; compute/DMA by pipe; queues are not thread-safe (the title synchronizes externally).
8. **Descriptors**: copies from any heap; reading a CPU-visible heap is write-combined (slow) on console as well.
