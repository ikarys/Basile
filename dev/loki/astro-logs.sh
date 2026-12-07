#!/bin/sh
# Demo log generator: one line per astro component every 5 s, pushed to Loki's HTTP API.
# Matchmaking fails on Redis one time in three, so an investigation has something to find.
push() {
  ts="$(date +%s)000000000"
  curl -s -o /dev/null -H 'content-type: application/json' http://loki:3100/loki/api/v1/push -d \
    "{\"streams\":[{\"stream\":{\"team\":\"astro\",\"service_name\":\"astro-$1\",\"astro_component\":\"$1\",\"level\":\"$2\"},\"values\":[[\"$ts\",\"$3\"]]}]}"
}
until curl -sf http://loki:3100/ready >/dev/null; do sleep 2; done
i=0
while true; do
  i=$((i + 1))
  push api info "GET /v1/profile 200 in $((20 + i % 30))ms"
  push auth info "token refreshed for player-$((i % 97))"
  if [ $((i % 3)) -eq 0 ]; then
    push matchmaking error "queue eu-west: redis timeout after 2000ms (redis-astro-01:6379), ticket dropped"
  else
    push matchmaking info "queue eu-west: match formed with 8 players in $((3 + i % 9))s"
  fi
  push payments warn "store provider latency $((800 + i % 400))ms above 750ms threshold"
  sleep 5
done
