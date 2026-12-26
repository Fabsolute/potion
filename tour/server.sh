#!/usr/bin/env bash
# Puts the tour on a server, and keeps it up to date. See README.md.
set -euo pipefail

usage() {
  cat <<'HELP'
The Potion tour on a server (Linux with systemd; installs Docker on Ubuntu)

  server.sh tour.example.com   put the tour online at this domain, or update it
  server.sh                    the same, with the domain it already has

  --branch NAME   the branch to follow (main)
  --no-webhook    do not update after a push to GitHub (--webhook: do again)
  --remove        take the tour off this server (the settings stay)

It lives in /opt/potion-tour. A web server that already has ports 80 and 443
stays as it is: a Caddy in Docker also gets the tour's site, for any other one
you are told what to add.
HELP
}

readonly repository=${TOUR_REPOSITORY:-https://github.com/Fabsolute/potion.git}
readonly home=${TOUR_HOME:-/opt/potion-tour}
readonly settings=$home/tour/.env
readonly units=/etc/systemd/system
readonly local_port=8095

say() { printf '%s\n' "$*"; }
warn() { printf 'Warning: %s\n' "$*" >&2; }
fail() { printf 'Error: %s\n' "$*" >&2; exit 1; }

# --- settings, in tour/.env (never run as shell code)

setting() { [[ ! -f $settings ]] || sed -n "s/^$1=//p" "$settings" | tail -1; }

save() {
  local new
  new=$(umask 077; mktemp "$settings.XXXXXX")
  [[ ! -f $settings ]] || grep -v "^$1=" "$settings" >"$new" || true
  [[ -z $2 ]] || printf '%s=%s\n' "$1" "$2" >>"$new"
  mv -f -- "$new" "$settings"
}

# What the machine can spare, unless .env says something else.
resources() {
  local cores memory
  cores=$(nproc)
  memory=$(awk '/^MemTotal/ { print int($2 / 1024) }' /proc/meminfo)
  pick() { [[ -n $(setting "$1") ]] || export "$1=$2"; }
  if ((cores > 2)); then pick TOUR_CPUS 2; elif ((cores == 2)); then pick TOUR_CPUS 1.5; else pick TOUR_CPUS 0.75; fi
  if ((cores > 2)); then pick TOUR_SLOTS 4; else pick TOUR_SLOTS 2; fi
  if ((memory > 3500)); then pick TOUR_MEMORY 1536m; else pick TOUR_MEMORY 1024m; fi
  # The build leaves a core and some memory to the machine's other services.
  if ((cores > 2 && $(available_memory) > 3500)); then pick TOUR_BUILD_JOBS $((cores - 1)); else pick TOUR_BUILD_JOBS 1; fi
}

# In MB, with swap.
available_memory() { awk '/^(MemAvailable|SwapFree)/ { n += $2 } END { print int(n / 1024) }' /proc/meminfo; }

# A build without enough memory could stop the machine's other services.
room_to_build() {
  local memory disk
  memory=$(available_memory)
  ((memory >= 1500)) || fail "building needs 1500 MB of free memory and there are $memory. Add swap, then try again:
  fallocate -l 2G /swapfile && chmod 600 /swapfile && mkswap /swapfile && swapon /swapfile && echo '/swapfile none swap sw 0 0' >>/etc/fstab"
  disk=$(df -Pm "$home" | awk 'NR == 2 { print $4 }')
  ((disk >= 4000)) || fail "building needs 4 GB of free disk space and there are $disk MB"
}

compose() { docker compose -f "$home/tour/compose.yaml" "$@"; }

# --- the machine

packages() {
  command -v apt-get >/dev/null || fail "install these first: $*"
  apt-get update -q
  # (A new version of Docker would restart it, and the other containers.)
  DEBIAN_FRONTEND=noninteractive apt-get install -y --no-remove --no-upgrade "$@"
}

prepare_machine() {
  local missing=()
  command -v git >/dev/null || missing+=(git)
  command -v curl >/dev/null || missing+=(curl)
  if ! docker compose version >/dev/null 2>&1 || ! docker buildx version >/dev/null 2>&1; then
    # shellcheck source=/dev/null
    [[ $(. /etc/os-release && echo "$ID") == ubuntu ]] || fail "install Docker Engine with Compose and Buildx first"
    if [[ $(dpkg-query -W -f='${db:Status-Status}' docker-ce-cli 2>/dev/null) == installed ]]; then
      missing+=(docker-ce docker-compose-plugin docker-buildx-plugin)
    else
      missing+=(docker.io docker-compose-v2 docker-buildx)
    fi
  fi
  ((${#missing[@]} == 0)) || packages ca-certificates "${missing[@]}"
  docker info >/dev/null 2>&1 || systemctl enable --now docker
  docker info >/dev/null || fail "Docker does not start"
}

has_systemd() { [[ -d /run/systemd/system ]]; }

valid_domain() {
  local label='[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?'
  [[ ${#1} -le 253 && $1 =~ ^($label\.)+[a-z]{2,63}$ ]]
}

# --- the code

lock() {
  exec 9>>"$home/.git/potion-tour.lock"
  flock -w 1800 9 || fail "another update is still running"
}

pull() {
  local branch=$1
  [[ -z $(git -C "$home" status --porcelain) ]] || fail "$home has changes of its own; nothing was updated"
  git -C "$home" fetch --quiet origin "+refs/heads/$branch:refs/remotes/origin/$branch"
  if [[ $(git -C "$home" branch --show-current) == "$branch" ]]; then
    git -C "$home" merge --quiet --ff-only "origin/$branch"
  else
    git -C "$home" checkout --quiet -B "$branch" "origin/$branch"
  fi
}

# --- the tour's container

# Builds the new version while the old one runs, and goes back to the old one
# if the new one does not start. (The build runs every lesson, so a commit
# that breaks one never gets here.)
start_tour() {
  local live=$home/.git/potion-tour-live container old='' unused
  room_to_build
  container=$(compose ps -q tour)
  if [[ -n $container ]]; then
    old=$(docker inspect -f '{{.Image}}' "$container")
    unused=$(docker image inspect -f '{{.Id}}' potion-tour:previous 2>/dev/null || true)
    # (Before the build: an image without a name may be gone after it.)
    docker image tag "$old" potion-tour:previous 2>/dev/null || old=''
    [[ -z $unused || $unused == "$old" ]] || docker image rm "$unused" >/dev/null 2>&1 || true
  fi
  say "Building the tour. The first time takes some minutes."
  # (No attestations: they make every build a new image.)
  BUILDX_NO_DEFAULT_ATTESTATIONS=1 compose build --quiet tour || fail "the build failed; what runs was not touched"
  if compose up -d --no-build --wait --wait-timeout 90 tour; then
    git -C "$home" rev-parse HEAD >"$live"
    return
  fi
  compose logs --tail=20 tour >&2 || true
  [[ -n $old && -s $live ]] || fail "the tour does not start"
  warn "the new version does not start; going back to $(cut -c1-7 "$live")"
  git -C "$home" show "$(cat "$live"):tour/compose.yaml" |
    TOUR_TAG=previous docker compose --project-directory "$home/tour" -f - up -d --no-build --wait --wait-timeout 90 tour ||
    fail "the old version does not start either"
  fail "the old version runs again"
}

# --- the web server in front

# Who has ports 80 and 443? Sets `front`:
#   own     nobody, or the Caddy from compose.yaml
#   caddy   another Caddy in Docker: `proxy` is its container
#   other   something else
find_front() {
  local id
  proxy=
  for id in $(docker ps -q --filter publish=443) $(docker ps -q --filter publish=80); do
    if [[ $(docker inspect -f '{{index .Config.Labels "com.docker.compose.project"}}' "$id") == potion-tour ]]; then
      front=own
      return
    fi
    if docker exec "$id" caddy version >/dev/null 2>&1; then
      front=caddy proxy=$id
      return
    fi
    front=other
    return
  done
  if [[ -n $(ss -Hltn '( sport = :80 or sport = :443 )') ]]; then front=other; else front=own; fi
}

# What a Caddy container runs now, as JSON. (Not its file: the configuration
# may have come from another one, from labels or through its API.)
running_caddy() {
  # shellcheck disable=SC2016
  docker exec "$1" sh -c 'u=http://127.0.0.1:2019/config/; wget -qO- "$u" 2>/dev/null || curl -fsS "$u"'
}

# Adds the tour's site to what the other Caddy runs, or takes it out when there
# is no domain. Everything else in its configuration stays as it is, and so do
# its files. A configuration with a mistake is refused as a whole. Nothing is
# loaded when nothing changes.
load_caddy() {
  local id=$1 domain=$2 running site='' new
  running=$(running_caddy "$id") || { echo "the configuration of the Caddy on port 443 cannot be read"; return 1; }
  if [[ -n $domain ]]; then
    site=$(docker exec -i -e "TOUR_DOMAIN=$domain" "$id" caddy adapt --config - --adapter caddyfile 2>/dev/null <"$home/tour/proxy/site.caddy") ||
      { echo "the Caddy on port 443 does not understand $home/tour/proxy/site.caddy"; return 1; }
  fi
  new=$(printf '%s\n%s\n' "$running" "$site" | compose exec -T tour potion-tour front) ||
    { echo "the tour's site does not fit into the configuration of the Caddy on port 443"; return 1; }
  [[ -n $new ]] || return 0
  docker exec -i "$id" caddy reload --config - <<<"$new" 2>&1
}

attach() {
  local domain try output=''
  domain=$(setting TOUR_DOMAIN)
  for ((try = 0; try < 15; try++)); do
    find_front
    [[ $front == caddy ]] || return 0
    if [[ $(docker inspect -f '{{index .NetworkSettings.Networks "potion-tour" | printf "%v"}}' "$proxy") == "<nil>" ]]; then
      docker network connect potion-tour "$proxy" || true
    fi
    if output=$(load_caddy "$proxy" "$domain"); then return 0; fi
    sleep 2 # It may still be starting.
  done
  printf '%s\n' "$output" >&2
  return 1
}

# The other Caddy forgets the tour when it starts again, and when somebody
# loads its file again: a look after each start of a container, and
# every five minutes.
watch_front() {
  local since status
  since=$(date +%s)
  bash "$home/tour/server.sh" --attach || true
  docker events --since "$since" --filter type=container --filter event=start --format '{{.Actor.ID}}' |
    while true; do
      status=0
      read -r -t 300 _ || status=$?
      # (Over 128: five minutes without a start. Otherwise Docker has stopped.)
      ((status == 0 || status > 128)) || break
      bash "$home/tour/server.sh" --attach </dev/null || true
    done
}

start_front() {
  find_front
  case $front in
    own)
      save TOUR_PROXY ''
      save TOUR_HTTP ''
      save TOUR_HTTPS ''
      own_front
      ;;
    caddy)
      # (Left from before this Caddy was there.)
      compose rm --stop --force web >/dev/null 2>&1 || true
      attach || fail "the Caddy on port 443 did not take the tour's site"
      ;;
    other)
      save TOUR_PROXY local
      save TOUR_HTTP "127.0.0.1:$local_port"
      save TOUR_HTTPS "127.0.0.1:$((local_port + 1))"
      own_front
      ;;
  esac
}

own_front() {
  local config
  config=$(setting TOUR_PROXY)
  compose up -d --no-build --no-deps web
  for _ in {1..15}; do
    if compose exec -T web caddy reload --config "/etc/caddy/${config:-site}.caddy" --adapter caddyfile >/dev/null 2>&1; then return; fi
    sleep 1
  done
  compose logs --tail=20 web >&2 || true
  fail "the web server does not start"
}

# --- systemd: the webhook's updates, and the watch on the other Caddy

# What the services get: Docker, the network and the tour's own folder.
restrictions() {
  cat <<UNIT
Environment=DOCKER_HOST=unix:///var/run/docker.sock
Environment=DOCKER_CONFIG=$home/.git/docker
Environment=GIT_TERMINAL_PROMPT=0
Environment=TOUR_HOME=$home
WorkingDirectory=$home
UMask=0077
NoNewPrivileges=true
CapabilityBoundingSet=
PrivateTmp=true
PrivateDevices=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=$home
ProtectKernelTunables=true
ProtectKernelModules=true
ProtectControlGroups=true
RestrictSUIDSGID=true
RestrictRealtime=true
UNIT
}

install_unit() { install -m 0644 /dev/stdin "$units/$1"; }

install_webhook() {
  local requests
  requests=$(docker volume inspect -f '{{.Mountpoint}}' potion-tour_updates)
  [[ $requests == /*/potion-tour_updates/_data ]] || fail "unexpected Docker volume: $requests"
  # (The request goes first: a push during an update starts another one.)
  install_unit potion-tour-update.service <<UNIT
[Unit]
Description=Update the Potion tour
After=network-online.target docker.service
Wants=network-online.target docker.service

[Service]
Type=oneshot
TimeoutStartSec=60min
ExecStartPre=+/usr/bin/rm -f $requests/requested
ExecStart=/bin/bash $home/tour/server.sh --deploy
$(restrictions)
UNIT
  install_unit potion-tour-update.path <<UNIT
[Unit]
Description=Wait for GitHub's webhook to ask for an update of the Potion tour
After=docker.service

[Path]
PathExists=$requests/requested

[Install]
WantedBy=multi-user.target
UNIT
  systemctl daemon-reload
  systemctl enable --quiet potion-tour-update.path
  systemctl restart potion-tour-update.path
}

install_watch() {
  install_unit potion-tour-proxy.service <<UNIT
[Unit]
Description=Keep the Potion tour's site in this machine's Caddy
After=docker.service
Wants=docker.service

[Service]
ExecStart=/bin/bash $home/tour/server.sh --watch-front
Restart=always
RestartSec=5
$(restrictions)

[Install]
WantedBy=multi-user.target
UNIT
  systemctl daemon-reload
  systemctl enable --quiet potion-tour-proxy.service
  systemctl restart potion-tour-proxy.service
}

remove_units() {
  local unit
  has_systemd || return 0
  for unit in "$@"; do
    [[ -f $units/$unit ]] || continue
    systemctl disable --quiet --now "$unit" 2>/dev/null || systemctl stop "$unit" || true
    rm -f -- "${units:?}/${unit:?}"
  done
  systemctl daemon-reload
}

# --- is it online?

answers() { [[ $(curl -q -fsS --connect-timeout 5 --max-time 15 "$@" 2>/dev/null) == ok ]]; }

check_online() {
  local domain=$1 try
  if [[ $front == other ]]; then
    answers --noproxy '*' "http://127.0.0.1:$local_port/health" || fail "the tour does not answer on port $local_port"
    cat <<TEXT

The tour runs, but another web server has ports 80 and 443. One step is left:
give it a site for $domain, with HTTPS, that passes everything on to
http://127.0.0.1:$local_port and sets X-Real-IP to the reader's address. In nginx:

    location / {
        proxy_pass http://127.0.0.1:$local_port;
        proxy_set_header Host \$host;
        proxy_set_header X-Real-IP \$remote_addr;
        client_max_body_size 2m;
    }
TEXT
    return
  fi
  say "Waiting for the HTTPS certificate."
  for ((try = 0; try < 60; try++)); do
    if answers --noproxy '*' --resolve "$domain:443:127.0.0.1" "https://$domain/health"; then break; fi
    sleep 2
  done
  if ((try == 60)); then
    docker logs --tail=20 "${proxy:-$(compose ps -q web)}" >&2 || true
    fail "no HTTPS on this server for $domain: does the domain point here, and are ports 80 and 443 open?"
  fi
  if answers "https://$domain/health"; then
    printf '\nThe tour is online: https://%s\n' "$domain"
  else
    warn "the tour runs here, but https://$domain does not reach it. Check the domain's DNS records and the firewall. With Cloudflare, set SSL to Full (strict)."
  fi
}

say_webhook() {
  cat <<TEXT

To update the tour after every push to $(setting TOUR_BRANCH), add this webhook once, on
https://github.com/Fabsolute/potion/settings/hooks/new

    Payload URL    https://$1/hooks/github
    Content type   application/json
    Secret         $(setting TOUR_WEBHOOK_SECRET)
    Events         Just the push event

The secret is also in $settings. Updates: journalctl -u potion-tour-update
TEXT
}

# --- what can be asked for

# Settings first, then the new code; that code does the rest (`release`).
online() {
  local domain=$1 branch=$2 webhook=$3
  prepare_machine
  branch=${branch:-$(setting TOUR_BRANCH)}
  branch=${branch:-main}
  [[ $branch =~ ^[A-Za-z0-9][A-Za-z0-9._/-]*$ ]] || fail "not a branch: $branch"
  domain=${domain:-$(setting TOUR_DOMAIN)}
  # (The script itself may come through standard input.)
  if [[ -z $domain ]] && { : </dev/tty; } 2>/dev/null; then
    read -r -p "The tour's domain (such as tour.example.com): " domain </dev/tty
  fi
  domain=${domain,,}
  valid_domain "$domain" || fail "give the tour's domain: server.sh tour.example.com"
  getent ahosts "$domain" >/dev/null || fail "$domain is not in the DNS yet. Point it to this server, then try again."
  if [[ ! -d $home/.git ]]; then
    say "Getting Potion into $home."
    git clone --quiet --branch "$branch" "$repository" "$home"
  fi
  lock
  pull "$branch"
  [[ -f $home/tour/server.sh ]] || fail "the branch $branch has no tour"
  save TOUR_DOMAIN "$domain"
  save TOUR_BRANCH "$branch"
  if [[ $webhook == off ]]; then
    save TOUR_WEBHOOK_SECRET ''
    save TOUR_WEBHOOK off
  elif [[ $webhook == on || $(setting TOUR_WEBHOOK) != off ]]; then
    save TOUR_WEBHOOK ''
    [[ $(setting TOUR_WEBHOOK_SECRET) =~ ^[0-9a-f]{64}$ ]] ||
      save TOUR_WEBHOOK_SECRET "$(od -An -N32 -tx1 /dev/urandom | tr -d ' \n')"
  fi
  exec bash "$home/tour/server.sh" --release
}

release() {
  local domain
  domain=$(setting TOUR_DOMAIN)
  lock
  start_tour
  start_front
  if ! has_systemd; then
    warn "no systemd here: the webhook cannot update the tour, and another Caddy forgets it when it restarts"
  else
    if [[ -n $(setting TOUR_WEBHOOK_SECRET) ]]; then
      install_webhook
    else
      remove_units potion-tour-update.path potion-tour-update.service
    fi
    if [[ $front == caddy ]]; then install_watch; else remove_units potion-tour-proxy.service; fi
  fi
  check_online "$domain"
  if has_systemd && [[ -n $(setting TOUR_WEBHOOK_SECRET) ]]; then say_webhook "$domain"; fi
}

# After a push, from systemd.
deploy() {
  lock
  pull "$(setting TOUR_BRANCH)"
  exec bash "$home/tour/server.sh" --deployed
}

deployed() {
  lock
  start_tour
  start_front
  say "The tour is at $(git -C "$home" log -1 --format='%h %s')."
}

remove() {
  [[ -f $home/tour/compose.yaml ]] || fail "there is no tour in $home"
  remove_units potion-tour-update.path potion-tour-update.service potion-tour-proxy.service
  find_front
  if [[ $front == caddy ]]; then
    load_caddy "$proxy" '' >/dev/null || warn "the Caddy on port 443 keeps the tour's site until it restarts"
    docker network disconnect potion-tour "$proxy" 2>/dev/null || true
  fi
  compose down
  say "The tour is off. Its settings are still in $settings."
}

main() {
  local domain='' branch='' webhook='' action=online
  while (($#)); do
    case $1 in
      -h | --help) usage; return ;;
      --branch) branch=${2:?--branch needs a name}; shift ;;
      --webhook) webhook=on ;;
      --no-webhook) webhook=off ;;
      --remove) action=remove ;;
      # For the script itself and its services.
      --release | --deploy | --deployed | --attach | --watch-front) action=${1#--} ;;
      -*) fail "unknown option $1 (see --help)" ;;
      *) [[ -z $domain ]] || fail "one domain, please"; domain=$1 ;;
    esac
    shift
  done
  ((EUID == 0)) || fail "run this as root (sudo)"
  resources
  case $action in
    online) online "$domain" "$branch" "$webhook" ;;
    watch-front) watch_front ;;
    *) "$action" ;;
  esac
}

main "$@"
