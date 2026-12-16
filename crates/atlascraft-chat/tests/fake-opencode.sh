#!/bin/sh
# Stands in for opencode in the tests: it speaks the Agent Client Protocol, costs nothing and
# records what it was given in the folder it runs in.
say() { printf '%s\n' "$1"; }

case $1 in
auth)
    say '[{"name":"someone"}]'
    exit 0 ;;
esac

# A file "old" in the folder stands for a version that does not read our agent.
mode=atlascraft
[ -f old ] && mode=build

options() {
    say "[{\"id\":\"model\",\"category\":\"model\",\"currentValue\":\"$1\",\"options\":[{\"value\":\"p/one\",\"name\":\"One\"},{\"group\":\"g\",\"options\":[{\"value\":\"p/two\",\"name\":\"Two\"}]}]},{\"id\":\"mode\",\"category\":\"mode\",\"currentValue\":\"$mode\"}]"
}
reply() { say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$1}"; }
update() { say "{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"s\",\"update\":$1}}"; }
finish() { say "{\"jsonrpc\":\"2.0\",\"id\":$turn,\"result\":{\"stopReason\":\"$1\"}}"; }

while IFS= read -r line; do
    printf '%s\n' "$line" >> input.log
    id=$(printf '%s' "$line" | sed -n 's/.*"id":\("[^"]*"\|[0-9]*\)[,}].*/\1/p')
    case $line in
    *'"method":"initialize"'*)
        reply '{"protocolVersion":1}' ;;
    *'"method":"session/new"'*)
        reply "{\"sessionId\":\"s\",\"configOptions\":$(options p/one)}" ;;
    *'"method":"session/set_config_option"'*)
        reply "{\"configOptions\":$(options p/two)}" ;;
    *'"method":"session/delete"'*)
        reply '{}' ;;
    *'"text":"build"'*)
        turn=$id
        update '{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Raising."}}'
        update '{"sessionUpdate":"tool_call","toolCallId":"t1","name":"atlascraft_stroke","status":"pending","rawInput":{}}'
        update '{"sessionUpdate":"tool_call_update","toolCallId":"t1","status":"in_progress","rawInput":{"radius":8}}'
        say '{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{"sessionId":"s","toolCall":{"toolCallId":"t1","name":"atlascraft_stroke"},"options":[{"optionId":"always","kind":"allow_always"},{"optionId":"once","kind":"allow_once"},{"optionId":"reject","kind":"reject_once"}]}}' ;;
    *'"optionId":"once"'*)
        update '{"sessionUpdate":"tool_call_update","toolCallId":"t1","status":"completed"}'
        finish end_turn ;;
    *'"text":"wait"'*)
        turn=$id
        say '{"jsonrpc":"2.0","id":8,"method":"session/request_permission","params":{"sessionId":"s","toolCall":{"toolCallId":"t2","name":"shell","rawInput":{}},"options":[]}}' ;;
    *'"method":"session/cancel"'*)
        finish cancelled ;;
    *'"text":"signed out"'*)
        say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"error\":{\"code\":-32000,\"message\":\"Sign in\"}}" ;;
    *'"text":"crash"'*)
        echo 'something broke' >&2
        exit 3 ;;
    esac
done
