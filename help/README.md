# FennecPace help

- [Before your first run](#before-your-first-run)
- [Free run](#free-run)
- [Workouts](#workouts)
- [Stop](#stop)
- [Sync with your own server](#sync-with-your-own-server)
- [Something doesn't work](#something-doesnt-work)

The pictures show the phone app with a simulated treadmill. On a computer the same buttons are there,
only arranged differently.

<img alt="The same app on a computer, during a workout" src="images/workout-desktop.png" width="420">

## Before your first run

FennecPace moves a real belt, and it has been tried on very few treadmills so far. Do these steps in
order, and stay **off the belt** until step 6. If anything looks wrong, stop there and don't run with
the app.

### 1. Try the safety key without the app

Start the belt slowly from the console and pull the safety key. The belt must stop. The key is the one
stop that always works; the Stop button in the app needs a working Bluetooth connection.

### 2. Read the safety notice

The app shows it at the first start. You find it again under **Settings, About**.

<img alt="The safety notice at the first start" src="images/safety-notice.png" width="200">

### 3. Set your limits

Open **Settings, Treadmill** and set **Max speed** and **Max incline** to values you are comfortable
with. The app never sends more than this. Start low; you can raise them later.

Some treadmills report a higher maximum than they reach. If the spec sheet says something else, set your
limits to the spec sheet. The **i** beside a setting explains it.

<img alt="Settings, Treadmill: max speed, max incline, incline step and ramp rate" src="images/settings-treadmill.png" width="200">

### 4. Test your treadmill

Switch the treadmill on. On the **Devices** page press **Scan** (on a computer **Scan for devices**),
then **Test** under "Check my treadmill". For about half a minute the app only reads what the treadmill
reports.

Treadmill not in the list? On some models Bluetooth or "FTMS" has to be switched on in the treadmill's
own menu first. Also close other training apps: many treadmills talk to one app at a time.

<img alt="The Devices page with a treadmill found by the scan" src="images/devices.png" width="200">

Then it asks before the belt moves. Nobody and nothing on the belt, safety key within reach, then press
**Start**. The belt starts, changes speed and stops on its own for a few minutes. If it has to be
started on the treadmill itself, the app says so and waits.

<img alt="The question before the belt moves" src="images/control-test.png" width="200">

The result tells you what works. The app remembers it and adapts to this treadmill.

<img alt="The result of the test: works with FennecPace" src="images/check-result.png" width="200">

### 5. Do a short free run with nobody on the belt

Stay beside the treadmill and keep the speed low. Check each point:

- The belt starts slowly and follows the speed you set.
- The app shows about the same speed as the console.
- **Hold Stop** in the app: the belt slows down, then stops.
- Start it again: it starts slowly, not at the old speed.
- The stop button on the console still works while the app is connected.

### 6. Now step on

Clip the safety key to your clothes, start at walking pace, and stay within reach of the console. Try
Stop once at walking pace before you go faster.

Repeat these steps on every new treadmill, and after every update of the app.

## Free run

1. On the **Devices** page press **Connect** next to your treadmill.
2. Press **Start free run**.
3. Press **Start** in the app or on the treadmill. Some treadmills can only be started on their own
   console; the app tells you.
4. Change speed and incline with **+** and **−**, or jump with the quick buttons. The belt always moves
   there step by step.
   How far one press moves the incline is up to you: **Settings, Treadmill, Incline step** (0.1 to 3 %).
   A treadmill with bigger steps moves by its own.

<img alt="A free run: speed, incline, quick buttons, Lap, Pause and Stop" src="images/free-run.png" width="200">

If you change the speed on the treadmill itself, the app follows.

On some treadmills the deck is already inclined when the console shows 0 %, for example by 2 %. The spec
sheet or the manufacturer can tell you. Set it on the **Devices** page under **Real incline at 0 %** while the
treadmill is connected. The run screen keeps the numbers of the console, with the difference beside them:
`3.0 % +2`. Workouts, routes and saved runs count with the real incline, so a step at 5 % sets the console to 3 %.

### km/h or mph

You choose what the app shows under **Settings, Run, Units**. How far one press on **+** or **−** goes depends on the
treadmill. The app finds out by itself when it connects.

| Treadmill counts in | App shows | One press | Example |
|---|---|---|---|
| km/h | km/h | 0.1 km/h | 10.0, then 10.1 km/h |
| mph | mph | 0.1 mph | 8.2, then 8.3 mph |
| mph | km/h | 0.1 mph | The app goes from 13.2 to 13.4 km/h, the treadmill from 8.2 to 8.3 mph |
| km/h | mph | 0.1 mph | The app goes from 6.2 to 6.3 mph, the treadmill from 10.0 to 10.1 km/h (some presses are 0.2 km/h) |

On a treadmill that counts in miles, the quick buttons go to the nearest 0.1 mph. Workouts always send the
exact speed, so the treadmill's display can differ a little from the plan.

After the run you see the summary. The run is already saved in the **History**. **Export FIT** gives you
a file for other running services.

<img alt="The summary after a run with heart rate, speed and incline" src="images/run-summary.png" width="200">

### Look at a run again

Open the run in the **History** and press **Replay**. It plays the run back with speed, pace, heart rate
and the workout step of every moment; tap the chart to jump. The button at the bottom right changes the
replay speed. A replay sends nothing to the treadmill.

**Export** also writes a **FennecPace** file: somebody else opens it with **Import** in their History,
sees the whole run with its plan and can replay it.

## Workouts

The **Workouts** page has ready-made templates. Pick one and press **Start**, or use it as the base for
your own. **New** builds one from scratch.

- **Repeat** repeats a group of steps, also a group of repeats: 3 times 4 fast runs with a longer break.
- **Split rounds** turns the rounds of a repeat into separate blocks, so you can change one of them. For
  example the first round at 0 %, the second at 1 % and the last at 2 %.
- **Suggest incline** fills in an incline for each step from its speed, as a stand-in for the air
  resistance outside: about 0.5 % at 9 km/h, 1 % at 13 km/h and 2 % at 18 km/h. It replaces the inclines
  that are there.

<img alt="The workout templates" src="images/workouts.png" width="200">

During a workout the app changes speed and incline for you and shows what comes next. **Skip** goes to
the next step, **+30 s** makes the current step longer, **Easier** and **Harder** shift the paces.

<img alt="A workout during an interval" src="images/workout.png" width="200">

A step with the target **No target** is yours: the belt slows down to your walking speed (the gentle stop
speed in the settings) and never speeds up for it. Then set any speed you like with **+**, **-** or the quick
buttons. The next step takes over again.

### Routes from a GPX file

**Import workouts** also reads a route as a `.gpx` file, from a route planner or a watch. On a phone you can
open the file with FennecPace instead. Each track in it becomes a workout.

<img alt="A run on a route: the map with the runner on it" src="images/route-run.png" width="200">

- The incline follows the hills of the route, as far as your treadmill and your limits allow. The speed is
  yours, or give the step a pace in the editor.
- A recorded run can bring its pace along. Under **Pace** in the import choose **Average** for the average
  pace of the whole run, or **Per km** for a step per kilometre at the pace you ran it. Pauses do not count.
  Each of these steps has a note on its hills.
- Tap a part of the **Profile** to see where it is on the map. **Go to step** opens that step in the list.
  A planned route holds no times, so there is nothing to choose.
- If you change the incline yourself, it stays where you put it. **Follow hills** goes back to the route.
- During the run you see where you are. **Whole route** shows all of it.
- **Load map** puts the map behind the route. It comes from OpenStreetMap, which then sees the area and your
  IP address, so the app asks for it only after your tap. **Settings, Data, Map pictures** switches it off again.

### Zwift workout files

Switch on **Settings, Data, Zwift workouts** to export workouts as Zwift workout files (`.zwo`). Importing
one works without it: open the file with FennecPace, or choose it with **Import workouts**.

- These files hold no speeds, only shares of a race pace. Under **Zwift pace** choose a race distance (1 mile,
  5 km, 10 km, half marathon or marathon) and enter the pace your Zwift profile has for it, or every speed is
  off. The export and the import show it again, and you can change it there.
- **Export** in the workouts then asks which kind of file you want: FennecPace or Zwift. A Zwift file holds one workout.
- To run a done run again in Zwift, open it in the **History**, press **Export** and choose **Zwift workout**.
  The file holds what you really ran, not the plan: every speed you held, for as long as you held it, with its
  incline. It works for free runs too.
- On a computer Zwift reads the files from `Documents/Zwift/Workouts/` and the folder with your Zwift number
  in it.
- A Zwift file cannot keep everything: pace zones become fixed speeds, steps without an end get one, and a
  route loses its map.

## Stop

**Hold** the Stop button for one second, so a stray touch can't stop the belt. The belt first slows down
to a walk, then stops. You choose that speed under **Settings, Treadmill, Gentle stop speed** (1.0 to
6.0 km/h), or switch **Gentle stop** off to stop without slowing down first.

On Android, Stop in the run notification and in the small window works with one tap, without a hold.
Swiping the app away during a run stops the belt without asking first.

In an emergency don't use the app: **pull the safety key.**

## Sync with your own server

You don't need this to use the app. If you have several devices, you can run a small server at home, and
workouts, settings and runs stay the same on Android, Linux and Windows. We run no server and receive
nothing. Before you connect a device, it sends nothing to any sync server.

Saved treadmills and a few settings that belong to one device, for example the volume, are not synced.

A device or browser that signs in again keeps its one entry in the list of devices. A connected app stays
signed in until you disconnect or remove it; a browser is signed out after 30 days without use, or 12 hours
if you untick **Keep me signed in**.

### Start the server

It needs a computer that is always on, with Docker or Podman; a Raspberry Pi 4 or 5 with a 64-bit system is
enough. Put the address of that computer in place of `192.168.1.20`:

```sh
mkdir -m 700 ~/fennecpace-server && cd ~/fennecpace-server
curl -fLO https://raw.githubusercontent.com/FennecPace/FennecPace/main/packaging/server/compose.yaml
echo "FENNECPACE_ADDRESS=https://192.168.1.20:8443" > .env
openssl rand -base64 24 > backup-passphrase
chmod 644 backup-passphrase
docker compose up -d
```

Give the computer a fixed address in your router: the devices remember the one they were connected with.

[More about the server](../packaging/server/README.md): without compose, behind a reverse proxy, updates, all
settings, and how to build it yourself.

### Make the first account

1. Run `docker logs fennecpace`. While there is no account, it has a line with
   `code` and `certificate`.
2. Open the server's address in a browser. It warns you, because the server made its own certificate. Look
   at the certificate in the browser: its SHA-256 fingerprint must be the one in the log.
3. Enter the code, a name and a password. This first account manages the server.
   The password needs 12 characters or more, with upper and lower case, a number and a symbol, and must
   not be easy to guess; the page shows what is missing. You can change these rules later under **Server settings**.
4. Save the **recovery code** that is shown once. It is the only way back in if you forget the password.
   Nobody can reset it for you.
   The browser stays signed in for 30 days after its last use. On a computer others use, switch off
   **Keep me signed in**: then it ends with the tab.
5. Recommended: switch on **Two-step sign-in** with an authenticator app under **My account**. This account can
   delete others and replace all data, and with it a stolen password is not enough.

For somebody else, press **Invite someone** under **Accounts**. An invite is for one account and works for
7 days. Everybody has their own data. With **Require two-step sign-in** under **Server settings**, every account has
to set it up on the web page before its devices sync.

If something goes wrong, **Server settings** ends with a **Log** of sign-ins, changes, backups and errors. **Export**
saves it as a `.log` file.

### Connect your devices

In the app open **Settings, Data, Sync**. You can:

- **Scan the QR code.** On the server's page it is under **My account, Add a device**. A device that is
  already connected can show one too. It works for one device and for 5 minutes.
- **Type** the server's address and the code beside the QR code, or **paste** the link.
- **Sign in** with name and password.
- **Make a new account** with an invite.

With a QR code or a link the app knows the server's certificate already. If you type the address, the app
shows the certificate and asks: compare it with `certificate` in the server's log.

**Sync** then says **Everything is synced**, with the number of workouts and runs and the time. Until it does,
it says what it is waiting for. **Sync now** starts a sync at once. So does the round
arrow button beside **Workouts** and **History** on a phone, and **Synced** in the sidebar on a desktop. Its dot is
green when everything is synced and amber when something needs you: press it to see what.

Changes from other devices arrive while no treadmill is connected. A workout or run you delete on one
device is deleted on the others too; you can bring it back for 30 days. If you disconnect a device, its data
stays on it and on the server, until you delete it there.

### Backups

The server makes an encrypted backup every night and keeps the last 7 days, 4 weeks and 12 months. You change
that on its page under **Backups**, where you can also check, download, restore and delete them. Without the
passphrase file no backups are made.

- Keep the passphrase somewhere else too; **Backups, Backup passphrase** shows it. Without it no backup opens,
  and a downloaded backup does not contain it.
- Copy the backups to another place now and then: the volume above is on the same disk as the data.

To restore on a new computer, set the server up as above with the **same passphrase**, stop it, and put the
backup back. Run this in the folder with the backup file, with its name at the end:

```sh
docker stop fennecpace
docker run --rm \
  -v fennecpace-data:/data \
  -v ~/fennecpace-server/backup-passphrase:/backup-passphrase:ro \
  -e FENNECPACE_BACKUP_PASSPHRASE_FILE=/backup-passphrase \
  -v "$PWD":/restore:ro \
  ghcr.io/fennecpace/fennecpace-server restore /restore/fennecpace-server-20270101-020000.fpbackup
docker start fennecpace
```

The certificate is in the backup, so devices that reach the new server at the old address go on syncing.

### Away from home

**Do not expose the server to the internet**, and do not forward its port in your router. Use a VPN into your
home instead, for example WireGuard or Tailscale. Set `FENNECPACE_ADDRESS` to an address that your devices
reach at home and through the VPN. Without a connection the app works as always and syncs later.

### Who can see what

The server stores workouts, runs and settings encrypted, with a key of its own for each account. That key is
itself locked with the password, the sign-in of each device and the recovery code. The person who runs the
server sees the names of accounts and their pictures, how many devices they have, when they were last used and
how much they store, and a log of sign-ins and changes, but not what is in the accounts. The names of devices, times and sizes are readable in the database.

The server has to open your data for a moment to answer your devices. Somebody who changes its program could
read it then, so use only a server you trust.

## Something doesn't work

Please tell us, even if it is only "it doesn't connect". A log helps us most.

1. Open **Settings, About, Developer** and switch on **Session log**.

   <img alt="Settings, About with Developer open and Session log switched on" src="images/settings-session-log.png" width="200">

2. Do again what went wrong, but only if it is safe. If the belt did something unexpected, stay off it.
3. Open **Settings, Data** and press **Export** beside **Export debug info**. You get one zip file.

   <img alt="Settings, Data with the row Export debug info" src="images/settings-data.png" width="200">

4. [Open an issue](https://github.com/FennecPace/FennecPace/issues), attach the zip, and tell us:
   - the brand and model of your treadmill
   - your phone or computer and its system version
   - what you did, what you expected, and what happened instead

**What is in the zip:** your app settings, the names and abilities of your saved devices, the last
treadmill check, the Bluetooth trace and your session logs. The logs include speeds, times and heart
rate if you use a sensor. Bluetooth addresses are left out. Anything attached to an issue is public, so
look inside first if you are unsure.

You can switch the session log off again afterwards.

What the app stores and what goes online is in the privacy policy under
**Settings, About, Privacy**.

For questions and ideas there is also a [Discord server](https://discord.gg/kYWrNeAkaa).
