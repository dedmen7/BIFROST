#!/usr/bin/env bash
# Run only against disposable containers on a private Docker network.
set -euo pipefail

network="bifrost-test-$$"
docker network create --internal --subnet=172.30.32.0/24 "$network"
cleanup() {
  docker logs "$network-observer" 2>/dev/null || true
  docker rm -f "$network-observer" "$network-supervisor" "$network-broker" >/dev/null 2>&1 || true
  docker network rm "$network" >/dev/null
}
trap cleanup EXIT

# The Supervisor's documented Ingress address and service discovery response.
docker run -d --network "$network" --ip 172.30.32.2 --network-alias supervisor --name "$network-supervisor" python:3.13-alpine \
  sh -c 'mkdir -p /www/services && echo "$1" > /www/services/mqtt && exec python -m http.server 80 --directory /www' \
  sh '{"result":"ok","data":{"host":"broker","port":1883,"ssl":false}}'
docker run -d --network "$network" --network-alias broker --name "$network-broker" --entrypoint sh eclipse-mosquitto:2 \
  -c 'printf "listener 1883\nallow_anonymous true\n" >/tmp/lab.conf && exec mosquitto -c /tmp/lab.conf'

docker run -d --network "$network" --network-alias observer --name "$network-observer" -e SUPERVISOR_TOKEN=fixture \
  -v "$PWD/bifrost/tests/options.json:/data/options.json:ro" bifrost:test

snapshot() {
  docker exec "$network-supervisor" wget -qO- http://observer:8099/api/snapshot
}
wait_for() {
  for i in {1..30}; do
    if snapshot | jq -e "$1" >/dev/null; then return; fi
    sleep 1
  done
  echo "Timed out waiting for $1" >&2
  exit 1
}
wait_for '.connected == true'
denied=$(docker exec "$network-observer" wget -O - http://127.0.0.1:8099/health 2>&1 || true)
grep -q '403' <<<"$denied"

publish_fixture() {
  docker exec "$network-broker" mosquitto_pub -h 127.0.0.1 -q 1 -r -t "zigbee2mqtt/$1" -m "$2"
}
publish_fixture bridge/devices '[{"friendly_name":"Test","definition":{"model":"PS-S04D","vendor":"Aqara"}}]'
publish_fixture bridge/state '{"state":"online"}'
publish_fixture Test '{"presence":true,"pir_detection":false,"illuminance":43}'
wait_for '.bridge and .devices[0].reading.category == "FP300" and .devices[0].reading.values.presence and .devices[0].reading.values.pir_detection == false'
docker stop -t 3 "$network-observer"
docker exec "$network-broker" mosquitto_sub -h 127.0.0.1 -C 1 -W 5 -t zigbee2mqtt/Test | jq -e '.illuminance == 43'
