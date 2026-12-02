#!/bin/bash
# ngfx-mcp.sh <calls.jsonl> [max_chars]   (NGFX_MCP=<path of ngfx-mcp.exe> if not the 2026.4.1 default)
# Talks to Nsight Graphics' MCP server (ngfx-mcp.exe, protocol 2026-07-28) over stdio in one session.
# Each line of calls.jsonl is {"name": "...", "arguments": {...}}; '$TRACE' is replaced by the
# trace_id that an earlier gpu_trace.open_trace returned. Prints each raw response line (cut).
calls=$1
max=${2:-60000}
exe="${NGFX_MCP:-/c/Program Files/NVIDIA Corporation/Nsight Graphics 2026.4.1/host/windows-desktop-nomad-x64/ngfx-mcp.exe}"
meta='"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{},"io.modelcontextprotocol/clientInfo":{"name":"victory-analysis","version":"1"}}'
coproc MCP { "$exe" --transport stdio --profile native --log-level error --tool-discovery flat-compact 2>/dev/null; }
id=0
send() { # method, params body (without braces)
    id=$((id + 1))
    local body=$2
    if [ -n "$body" ]; then body="{$meta,$body}"; else body="{$meta}"; fi
    printf '{"jsonrpc":"2.0","id":%d,"method":"%s","params":%s}\n' "$id" "$1" "$body" >&"${MCP[1]}"
    local line
    while IFS= read -r -t 900 line <&"${MCP[0]}"; do
        case "$line" in
            *"\"id\":$id,"* | *"\"id\":$id}"*) REPLY_LINE=$line; return 0 ;;
        esac
    done
    REPLY_LINE="NO RESPONSE"
    return 1
}
send server/discover ""
trace=""
while IFS= read -r call || [ -n "$call" ]; do
    case "$call" in ""|"#"*) continue ;; esac
    call=${call//\$TRACE/$trace}
    echo "### $call"
    body=${call#\{}; body=${body%\}}
    send tools/call "$body"
    if [[ "$call" == *gpu_trace.open_trace* ]]; then
        t=$(printf '%s' "$REPLY_LINE" | grep -o 'trace_id[\\"]*:[\\" ]*[A-Za-z0-9_.:-]*' | head -1 | sed 's/.*[\\" :]//')
        [ -n "$t" ] && trace=$t && echo "trace_id=$trace"
    fi
    printf '%s\n' "${REPLY_LINE:0:$max}"
done < "$calls"
exec {MCP[1]}>&-
wait
