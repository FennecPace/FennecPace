# The sync server

One container with one program: the sync server and its web page for accounts and backups. The image is about
36 MB (Debian "distroless", no shell in it), for x86-64 and 64-bit ARM (Raspberry Pi 4 and 5).

What sync does and how to connect devices is in the [help](../../help/README.md#sync-with-your-own-server).

You need a computer that is always on, with Docker and its compose plugin or with Podman. **Do not expose the
server to the internet.** Away from home, use a VPN.

## With compose

1. Make a folder with the [compose file](compose.yaml):

   ```sh
   mkdir -m 700 ~/fennecpace-server && cd ~/fennecpace-server
   curl -fLO https://raw.githubusercontent.com/FennecPace/FennecPace/main/packaging/server/compose.yaml
   ```

2. Write the address your devices will use into `.env`. Give the computer a fixed address in your router
   first, because the devices remember it:

   ```sh
   echo "FENNECPACE_ADDRESS=https://192.168.1.20:8443" > .env
   ```

3. Make the passphrase that locks the backups. The server runs as user 65532 and has to be able to read it;
   the folder itself is closed to others:

   ```sh
   openssl rand -base64 24 > backup-passphrase
   chmod 644 backup-passphrase
   ```

   Keep a copy in your password manager. Without it no backup opens.

4. Start it and read the log:

   ```sh
   docker compose up -d
   docker compose logs
   ```

   While there is no account, it has a line like this:

   ```json
   {"level":"info","msg":"No account yet. The first one manages this server: …","code":"…","certificate":"…"}
   ```

5. [Make the first account](#the-first-account) with that `code`.

## By hand

The same without compose, after steps 1 to 3 (no compose file needed):

```sh
docker run -d --name fennecpace --restart unless-stopped \
  --read-only --cap-drop ALL --security-opt no-new-privileges --memory 256m \
  -p 8443:8443 \
  -v fennecpace-data:/data \
  -v fennecpace-backup:/backup \
  -v ~/fennecpace-server/backup-passphrase:/backup-passphrase:ro \
  -e FENNECPACE_BACKUP_PASSPHRASE_FILE=/backup-passphrase \
  -e FENNECPACE_ADDRESS=https://192.168.1.20:8443 \
  ghcr.io/fennecpace/fennecpace-server:latest
docker logs fennecpace
```

Then [make the first account](#the-first-account).

The log has one JSON object a line, with `time`, `level` (`info`, `warn`, `error`) and `msg`, for log viewers.

## The first account

It manages the server. There is no default name or password.

1. Open the server's address in a browser. It warns you, because the server made its own certificate: the
   SHA-256 fingerprint the browser shows must be the `certificate` in the log. Behind a proxy with a real
   certificate there is no warning, and none in the log.
2. The page says **Set up this server**. Enter the `code` from the log as **Set-up code**, then a name and a
   password.
3. Save the **recovery code**. It is shown once, and it is the only way back in if you forget the password.
4. Recommended: switch on **Two-step sign-in** under **My account**. This account can delete others and replace
   all data, and with it a stolen password is not enough.
5. Connect your devices: **My account, Add a device** shows a QR code, and the app scans it under **Settings,
   Data, Sync**. For other people: **Accounts, Invite someone**.

No code in the log? Then there is an account already.

## Behind a reverse proxy

With a proxy that has a real certificate, browsers show no warning. The server then speaks plain HTTP, only to
the proxy:

- Set `FENNECPACE_PLAIN_HTTP=1` and `FENNECPACE_ADDRESS` to the proxy's address, for example
  `https://fennec.example.org`.
- Remove `ports`, and put the container into the proxy's network.
- Uploaded backups can be large: allow big request bodies.

For Traefik, with a network `proxy` and a certificate resolver `letsencrypt`, a `compose.override.yaml` beside
the compose file is enough:

```yaml
services:
  server:
    environment:
      FENNECPACE_PLAIN_HTTP: "1"
    ports: !reset []
    networks: [proxy]
    labels:
      traefik.enable: "true"
      traefik.docker.network: proxy
      traefik.http.services.fennecpace.loadbalancer.server.port: "8443"
      traefik.http.routers.fennecpace.rule: Host(`fennec.example.org`)
      traefik.http.routers.fennecpace.entrypoints: websecure
      traefik.http.routers.fennecpace.tls.certresolver: letsencrypt

networks:
  proxy:
    external: true
```

For Caddy: `fennec.example.org { reverse_proxy fennecpace:8443 }`.

## Update

```sh
docker compose pull
docker compose up -d
```

By hand: `docker pull` the image, `docker rm -f fennecpace`, and start it as above. The data stays in the two
volumes. Make a backup first (**Backups, Back up now**), and update the server before the apps.

The tags are `latest`, a version (`0.5.0`) and a version line (`0.5`).

## Backups

Every night an encrypted backup goes to `/backup`. That volume is on the same disk as the data, so copy the
backups to another place too, or mount a folder of another disk:

```sh
sudo install -d -o 65532 -g 65532 /mnt/other-disk/fennecpace
```

and in the compose file `- /mnt/other-disk/fennecpace:/backup`.

To move to a new computer, set the server up with the **same passphrase** and
[put the backup back](../../help/README.md#backups).

## Settings

| Variable | Meaning | Default |
|---|---|---|
| `FENNECPACE_ADDRESS` | The address devices use, with `https://` | none; needed for QR codes |
| `FENNECPACE_BACKUP_PASSPHRASE_FILE` | File with the backup passphrase | none: no backups are made |
| `FENNECPACE_PLAIN_HTTP` | `1`: no TLS, for a reverse proxy | off |
| `FENNECPACE_LISTEN` | Address and port inside the container | `0.0.0.0:8443` |
| `FENNECPACE_DATA`, `FENNECPACE_BACKUP` | Folders of the data and the backups | `/data`, `/backup` |

Commands, for example `docker exec fennecpace /fennecpace-server backup`: `backup` makes a backup now,
`invite` prints an invite, `health` says whether the server answers. `restore <file>` puts a backup back while
the server is stopped.

## Build it yourself

```sh
git clone https://github.com/FennecPace/FennecPace.git
cd FennecPace
docker build -f packaging/server/Containerfile -t fennecpace-server .
bash packaging/server/test-image.sh fennecpace-server
```

With Podman add `--format docker`, or the health check is left out, and use `DOCKER=podman` for the test. Then
put `fennecpace-server` in place of the image's name. On a Raspberry Pi the build takes a while.

## In CI

A tag, or a run started by hand, builds the image on an x86-64 and an ARM machine and tries it with
`test-image.sh`. A tag also publishes it at `ghcr.io/fennecpace/fennecpace-server`, after the release.
