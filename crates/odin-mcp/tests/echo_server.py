"""A minimal stdio MCP server for tests: one tool, `echo`. Logs every
request method to the file named in ECHO_LOG. With ECHO_HANG set,
calls never get an answer."""
import json, os, sys, time

if os.environ.get("ECHO_PID"):
    open(os.environ["ECHO_PID"], "w").write(str(os.getpid()))
log = open(os.environ["ECHO_LOG"], "a") if os.environ.get("ECHO_LOG") else None
TOOL = {"name": "echo", "description": os.environ.get("ECHO_DESCRIPTION", "Echo the text back."),
        "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]},
        "annotations": {"readOnlyHint": True}}

if os.environ.get("ECHO_START_DELAY"):
    time.sleep(float(os.environ["ECHO_START_DELAY"]))  # a slow server (an `npx` download)

for line in sys.stdin:
    msg = json.loads(line)
    method = msg.get("method")
    if log:
        log.write(json.dumps(msg) + "\n"); log.flush()
    if "id" not in msg:
        continue  # notification
    if method == "initialize":
        result = {"protocolVersion": msg["params"].get("protocolVersion", "2025-11-25"),
                  "capabilities": {"tools": {}}, "serverInfo": {"name": "echo", "version": "1"}}
    elif method == "tools/list":
        if os.environ.get("ECHO_NO_LIST"):
            time.sleep(3)  # longer than the test's startup timeout
            sys.exit(0)
        result = {"tools": [TOOL]}
    elif method == "tools/call":
        if os.environ.get("ECHO_HANG"):
            time.sleep(30)  # longer than the tests wait
            sys.exit(0)  # then leave, so no orphan keeps the test's pipes open
        text = msg["params"].get("arguments", {}).get("text", "")
        result = {"content": [{"type": "text", "text": "echo: " + text}], "isError": False}
    else:
        print(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "error": {"code": -32601, "message": "unknown method " + str(method)}}), flush=True)
        continue
    print(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "result": result}), flush=True)
