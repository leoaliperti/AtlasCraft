#!/bin/sh
# Stands in for Claude Code in the tests: it speaks the streaming JSON protocol, costs nothing
# and records what it was given in the folder it runs in.
printf '%s\n' "$@" > args.log

say() { printf '%s\n' "$1"; }
ok() { say "{\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"$1\",\"response\":{}}}"; }

while IFS= read -r line; do
    printf '%s\n' "$line" >> input.log
    id=$(printf '%s' "$line" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
    case $line in
    *'"subtype":"initialize"'* | *'"subtype":"set_model"'*)
        ok "$id" ;;
    *'"subtype":"interrupt"'*)
        ok "$id"
        say '{"type":"result","subtype":"error_during_execution","is_error":true}' ;;
    *'"content":"build"'*)
        say '{"type":"system","subtype":"init","session_id":"s1","model":"fake","mcp_servers":[{"name":"atlascraft","status":"failed"}]}'
        say '{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Raising."}}}'
        say '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"mcp__atlascraft__stroke","input":{"radius":8}}]}}'
        say '{"type":"control_request","request_id":"p1","request":{"subtype":"can_use_tool","tool_name":"mcp__atlascraft__stroke","input":{"radius":8}}}' ;;
    *'"behavior":"allow"'*)
        say '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1"}]}}'
        say '{"type":"result","subtype":"success","is_error":false}' ;;
    *'"content":"signed out"'*)
        say '{"type":"assistant","error":"authentication_failed","message":{"content":[{"type":"text","text":"Please run /login"}]}}'
        say '{"type":"result","subtype":"success","is_error":true,"result":"Please run /login"}' ;;
    *'"content":"crash"'*)
        echo 'something broke' >&2
        exit 3 ;;
    esac
done
