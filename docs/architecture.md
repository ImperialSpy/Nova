# Architecture

```
 user's files (outside repo)             Nova
 â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€             â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€
 game assets â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â–º nvrt-pipeline + nvrt-game
                                         (nvrt-formats, nvrt-shader)
                                                    â”‚
                                                    â–¼
                                         cache_dir: converted data
                                                    â”‚
 game executable â”€â–º nvrt-loader â”€â”€â”€â”€â–º title code (native x86-64)
                    prepare, map, bind      â”‚ imports
                                            â–¼
                                         nvrt-hle â”€â”€ host Windows (shared APIs)
                                            â”‚ D3D12.X
                                            â–¼
                                         nvrt-gpu â”€â–º host D3D12
                                            â”‚ shaders at pipeline creation
                                            â–¼
                                         nvrt-shader â—„â”€â–º cache_dir
```

Shaders are translated when the title creates a pipeline, from the bytes it
passes, wherever it loaded them from (executable, archive, memory).
Converting them ahead of time from files is only a warm-up.

## Crates

| Crate | Role |
|-------|------|
| `nvrt-core` | config, asset-policy guard, logging |
| `nvrt-pe` | read-only PE32+ and import-library analysis |
| `nvrt-loader` | prepare, map, bind, inline call/entry hooks (`callhook`), and start the title image |
| `nvrt-hle` | console API implementations, host pass-through policy, and native mouse/map/menu input hooks (`mousehook`, `gameinput`) |
| `nvrt-gpu` | D3D12.X objects, command lists and GPU memory â†’ host D3D12 |
| `nvrt-shader` | Xbox shader containers â†’ host shaders |
| `nvrt-formats` | the GPU's texture layouts (sizes, tiling, detiling), BCPack, audio codecs |
| `nvrt-pipeline` | converter trait, content-addressed cache |
| `nvrt-game` | the title-specific formats, build identities, hooks |
| `apps/Nova` | command-line front end |
| `xtask` | asset-policy check, git hooks |
| `tests/fixtures/hle-probe` | a stand-in "title" (our own code) for loader tests |

Everything except `nvrt-game` is platform-level and can be tested with
any Xbox Series title.

## Import resolution

For every `dll!function` the title imports, in order:

1. our implementation in `nvrt-hle::modules` (always wins);
2. the host's own function, if `HostPolicy` allows that DLL;
3. an export of a DLL the title ships beside its executable, mapped like
   the executable (only DLLs neither of the above serves);
4. a generated stub that names the import when called (`--unimplemented
   trap` breaks into the debugger and aborts; `zero` logs once and returns 0).

`LoadLibrary*` of a console-only DLL we implement (e.g. `xgameruntime.dll`)
returns a pseudo handle; `GetProcAddress` on it finds our functions.
`LoadLibrary*` of a title DLL returns its mapped image, mapping it first if
nothing imports it. By name, as by import, a title gets only host DLLs
`HostPolicy` passes through, and `GetProcAddress` on one returns our
override where import binding would.
`QueryApiImpl` hands out our runtime objects by provider and interface id
(`nvrt-hle::modules::xgameruntime` lists the areas); online areas answer
as an offline console. Game saves are files under `NVRT_DATA_DIR`.

Title storage is a drive on the console, and titles build paths on that.
`nvrt-hle::modules::files` binds every path-taking title import
(kernel32 and the C/C++ runtime) and rewrites paths on a virtual drive to
the host folder behind it; persistent local storage is one such drive over
a folder under `NVRT_DATA_DIR`. Other paths reach the host unchanged.

An exe's code reaches its static TLS as slot 0; mapped as a DLL it gets
another slot, so the loader redirects those loads (`nvrt-loader::tls`).
`nvrt-loader::callhook` uses the same `rel32`-reachable trampoline pool for
verified call-site redirects and entry/return hooks (`nvrt-hle::mousehook`
for 1:1 mouse camera injection, vehicle auto-center bypass, 1:1 map drag and
cursor-pivot zoom, and native `fwui` menu hover focus, coordinated with
`nvrt-hle::modules::gameinput` and `lifecycle`).
`nova run --execute` installs a crash reporter that names faults as
`module+rva` and unwinds the faulting thread's stack
(`nvrt-loader::crash`).

`nova census` shows this classification without running anything (it
does not map title DLLs; `nova run` without `--execute` does).

## Shaders

`nvrt_shader::ir::build` turns a native program into SSA, one
instruction per machine instruction. `nvrt_shader::structure` then
removes EXEC: lane masks become per-lane booleans, wave-wide mask tests
become per-lane branches, and vector instructions keep a guard only where
a lane can reach them with its EXEC bit clear. `nvrt_shader::resource`
traces each descriptor and scalar memory address to the root parameter it
comes from (table, heap, root descriptor or constant). A descriptor a
waterfall loop reads from the first lane (`v_readfirstlane_b32`) is traced
to the per-lane load or choice that gives each lane its own (a mask's
`v_cndmask_b32`, or an if/else whose arms each set it: traced on the paths
the lanes take, from structurisation), and accessed with a non-uniform heap
index in one pass. `nova translate`
runs every shader it finds (containers, SGD5 files) through these and
lists what they cannot handle yet.
