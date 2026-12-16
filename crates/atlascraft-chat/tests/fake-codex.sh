#!/bin/sh
# Stands in for Codex in the tests: it speaks the app-server protocol, costs nothing and records
# what it was given in the folder it runs in.
say() { printf '%s\n' "$1"; }

case $1 in
mcp)
    say '[{"name":"mine","transport":{"env":{"TOKEN":"x"}}},{"name":"atlascraft"}]'
    exit 0 ;;
esac
printf '%s\n' "$@" > args.log

turn() { say "{\"method\":\"turn/completed\",\"params\":{\"threadId\":\"th\",\"turn\":{\"id\":\"u1\",$1}}}"; }
started() {
    say "{\"id\":$id,\"result\":{\"turn\":{\"id\":\"u1\"}}}"
    say '{"method":"turn/started","params":{"threadId":"th","turn":{"id":"u1"}}}'
}

while IFS= read -r line; do
    printf '%s\n' "$line" >> input.log
    id=$(printf '%s' "$line" | sed -n 's/.*"id":\("[^"]*"\|[0-9]*\)[,}].*/\1/p')
    case $line in
    *'"method":"initialize"'*)
        say "{\"id\":$id,\"result\":{}}" ;;
    *'"method":"model/list"'*)
        say "{\"id\":$id,\"result\":{\"data\":[{\"model\":\"m1\",\"displayName\":\"Model One\",\"hidden\":false},{\"model\":\"m2\",\"displayName\":\"Hidden\",\"hidden\":true}]}}" ;;
    *'"method":"thread/start"'*)
        say '{"method":"mcpServer/startupStatus/updated","params":{"threadId":null,"name":"atlascraft","status":"failed"}}'
        say "{\"id\":$id,\"result\":{\"thread\":{\"id\":\"th\"},\"model\":\"fake\"}}" ;;
    *'"text":"build"'*)
        started
        say '{"method":"item/agentMessage/delta","params":{"threadId":"th","itemId":"a","delta":"Raising."}}'
        say '{"method":"item/started","params":{"threadId":"th","item":{"type":"mcpToolCall","id":"t1","server":"atlascraft","tool":"stroke","arguments":{"radius":8}}}}'
        say '{"id":7,"method":"mcpServer/elicitation/request","params":{"threadId":"th","serverName":"atlascraft","mode":"form","message":"Allow?","requestedSchema":{"type":"object","properties":{}},"_meta":{"tool_params":{"radius":8}}}}' ;;
    *'"action":"accept"'*)
        say '{"method":"item/completed","params":{"threadId":"th","item":{"type":"mcpToolCall","id":"t1","status":"completed"}}}'
        turn '"status":"completed"' ;;
    *'"text":"wait"'*)
        started ;;
    *'"method":"turn/interrupt"'*)
        say "{\"id\":$id,\"result\":{}}"
        turn '"status":"interrupted"' ;;
    *'"text":"signed out"'*)
        started
        turn '"status":"failed","error":{"message":"Sign in","codexErrorInfo":"unauthorized"}' ;;
    *'"text":"crash"'*)
        echo 'something broke' >&2
        exit 3 ;;
    esac
done
