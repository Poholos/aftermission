# Aftermission

Post-mission review of ArduPilot dataflash (`.bin`) logs: a tool for the
desktop and the browser, written in Rust on
[egui](https://github.com/emilk/egui), reading logs
through [dflog](https://github.com/Poholos/dflog) and drawing the map
with [walkers](https://github.com/podusowski/walkers). It is for looking
at what a vehicle did after the flight, drive or dive: plotting any field
of any message against time, over the flight modes, with the values under
the cursor read out, the track on a map, the log's events in a list and
its parameters in a table, the whole flight played back across them, a
second flight compared beside it, several vehicles' logs on one map and
one timeline, and the data out again as CSV, a `.param` file or Parquet,
and the tracks as GPX or KML.

![The whole window at the demo flight's GPS fault: roll against desired
roll and altitude over the flight mode bands with the playhead at the
fault and the playback controls under the plot, the vehicle's arrow on
the survey track on the map, and the fault's rows in the events
list](assets/hero/overview.png)

The first three pictures are of the demo log, which the app generates on
the spot: a quadcopter arms on a field in Iowa, climbs to 50 m, flies
six survey legs of 400 m in a crosswind, has its speed raised from the
ground station and its GPS fail for two seconds on the way, and returns
to land, eight and a half minutes in all. Every value in it is invented,
the date included. File > Open demo log opens it, as do the start
screen's Try the demo button and `?demo` on the web page's address: [the
demo in the browser](https://aftermission.poholos.com/?demo). It opens
with desired roll and roll plotted, unless the plot already has a series
on it. File > Open demo pair, or the start screen's Try a comparison
button, opens it beside a second sortie from the same field two hours
later, flown on retuned gains in a stronger wind with PID logging on,
which the first does not have, to try comparing two logs: [the pair in
the browser](https://aftermission.poholos.com/?compare).

File > Open demo fleet, or the start screen's Try a fleet button, opens
six more flights, as invented as the rest: six quadcopters launched 40
seconds apart to survey one field, a strip each. See [the fleet in the
browser](https://aftermission.poholos.com/?fleet). Two of them are worth
a look. The first turned back early, which leaves a hole in its strip on
the map; the plot opens with its battery's voltage beside the second
one's, and a click where its mode turns to RTL brings up the failsafe in
the events. The second flew slower than the rest and landed last; the
setting is under Parameters > Differences.

Map tiles © [OpenStreetMap](https://www.openstreetmap.org/copyright)
contributors.

| | |
|---|---|
| ![The ground speed over the flight above the parameter table, filtered to WP_, with WP_SPD unfolded to its change](assets/hero/parameters.png) | ![The plot alone, zoomed on one turn of the survey: roll against desired roll with the legend and the readout](assets/hero/survey-turn.png) |
| The speed parameter unfolded to its history; a click on its change put the cursor there, where the ground speed rises from 8 to 10 m/s. | One turn of the survey zoomed in: the roll the controller asked for against the roll flown, read out at the cursor. |

![The demo pair compared: the pitch of both flights lined up at arming,
the second one's line lighter, over the five parameters whose values
differ between them](assets/hero/compare.png)

The demo pair compared: both flights' pitch lined up at arming, the second
sortie's lighter line leaning further into its stronger wind, read out
with the difference at the cursor, over the five parameters whose values
differ between the two.

![The demo fleet: six tracks on the map in six colors with an arrow for
each vehicle, the first one's cut short, beside the battery voltage of
the first two under a lane of flight modes for each of the six, and over
the events list with the battery failsafe in it](assets/hero/fleet.png)

The demo fleet 20 seconds after the first vehicle turned back, all six in
the air. It is on its way home across the other strips, with the rest of
its own not flown. On the plot its battery's voltage is well under the
second one's, the lanes over it show the one vehicle that went to RTL
early, and the events list has the failsafe.

## Downloads

Builds for Windows, Linux and macOS come with each release on the
[releases page](https://github.com/Poholos/aftermission/releases/latest),
one archive per system:

| System | Archive |
|---|---|
| Windows, x86-64 | `aftermission-<version>-x86_64-pc-windows-msvc.zip` |
| Linux, x86-64 | `aftermission-<version>-x86_64-unknown-linux-gnu.tar.gz` |
| macOS, Apple silicon | `aftermission-<version>-aarch64-apple-darwin.tar.gz` |
| macOS, Intel | `aftermission-<version>-x86_64-apple-darwin.tar.gz` |

Each archive holds the program, the license, the licensing note, this
README and the third-party notices; `SHA256SUMS` beside them lists their
checksums. The programs are not signed, which each system meets in its
own way:

- **Windows** may stop the program with "Windows protected your PC", as
  it does any unsigned program from the internet; More info > Run anyway
  starts it.
- **macOS** keeps a downloaded archive's contents in quarantine and
  refuses an unsigned program with "cannot be opened because the
  developer cannot be verified". After extracting,
  `xattr -d com.apple.quarantine aftermission` lets it run, from the
  terminal or by a double-click. There is no `.app` bundle yet, so the
  Dock shows a generic icon.
- **Linux** needs, at run time, the X11 or Wayland client libraries and
  xkbcommon, and for the file dialogs a running xdg-desktop-portal with a
  backend (GTK, GNOME or KDE). A full desktop has all of them; under a
  bare window manager without the portal, File > Open and the save
  dialogs do nothing, and a log opens from the command line. The program
  is built on Ubuntu 24.04, so it needs glibc 2.39 or later.

## What it does

The tool is early. What works today:

- **Opening a log** by drag and drop, the file dialog (Ctrl+O) or a path
  on the command line, or several at once. The file is read into memory
  and indexed on a worker thread, so the window stays live; the last
  eight logs are kept under File > Open recent. A file that is not a
  dataflash log does not open: the log on screen stays, and the error
  says what the file is, such as a zip archive. Telemetry logs (`.tlog`)
  and PX4 logs (`.ulg`) do not open; support for them is being
  considered, and you can ask for it on GitHub:
  [`.tlog`](https://github.com/Poholos/aftermission/issues/2),
  [`.ulg`](https://github.com/Poholos/aftermission/issues/3).
  File > Open demo log opens the demo flight above, to try the tool
  without a log at hand, and the two items under it the demo pair and the
  demo fleet. File > Close closes the log, and any others open beside it,
  and goes back to the start screen, as Ctrl+W does in the desktop app
  while no text field has the keyboard and no export window, tile server
  window or About is open; the series on the plot stay picked for the
  next log, except those a demo opens with, if you left them as they
  were. The items that open a log or close one wait while another is
  being indexed or an export written.
- **The side panel** lists every message type in the log with its record
  count, and unfolds each to its fields, labeled with the units the log's
  own `UNIT`, `MULT` and `FMTU` records give them (`Roll (deg)`,
  `GyrX (rad/s)`). A type logged in several instances, such as `IMU` on a
  board with three, unfolds to `IMU[0]`, `IMU[1]` and so on, each with its
  own fields. A filter box narrows the list by type or field name.
- **The plot** draws any number of fields at once. Each series sits on the
  left or the right axis, chosen from its chip above the plot; the right
  axis is scaled to the series on it and labeled in their values. Drag or
  scroll to pan, Ctrl+scroll or pinch to zoom, right-drag a box to zoom
  into it, double-click to see the whole flight again. Long series are
  thinned to the pixels on screen, keeping every spike. A legend names the
  series, and the readout under the plot gives every series' value at the
  cursor.
- **Time** reads in seconds since boot, or in UTC through the first GPS fix
  (View > Time axis). Fields are converted to their unit where the log
  says how, so `TimeUS` plots in seconds.
- **Flight modes** from the `MODE` records show as colored bands behind
  the plot, named per vehicle (Copter, Plane, Rover, Sub, AntennaTracker
  and Blimp mode tables), the vehicle read from the firmware banner. A
  name too long for its band is shortened or left out; zoom in to see it.
- **The map** draws the vehicle's track from the EKF's `POS` records, or
  from `GPS` when a log has none, over OpenStreetMap tiles, with the
  plot's cursor marked on it by an arrow along the vehicle's heading: the
  yaw of the `ATT` records, or the course over the ground in a log
  without them. Hovering the track reads a point's time and altitude; a
  click seeks the plot to it. The tiles come from
  `tile.openstreetmap.org` under its [usage
  policy](https://operations.osmfoundation.org/policies/tiles/), cached on
  disk next to the settings; View > Map tiles turns them off, and the
  track then draws on a plain background with nothing downloaded.
- **Tiles from another server**, such as one with satellite pictures or
  one on your own network: View > Tile server takes its address, as in
  `https://example.com/tiles/{z}/{x}/{y}.png`, with `{z}`, `{x}` and
  `{y}` where the zoom level, the column and the row go. `{-y}` is the
  row counted from the bottom. Type the credit its provider asks for,
  and the map shows it in its corner. The server sees which areas you
  look at, and its terms of use are yours to meet. An address that is not
  usable draws no tiles; the map never goes back to OpenStreetMap by
  itself. A provider's key is part of the address. The app shows it only
  in that window, but keeps it as plain text in the settings file and
  among the tiles on disk. With `RUST_LOG` set, the log can show it too,
  for each tile that did not come; look before you send a log to anyone.
- **When no tiles come** for three seconds, a line in the map's corner
  says so and names the server. Click it to try again. It says Waiting
  while downloads are still running. Without a connection, or zoomed out
  past what a server has, the track still draws on a plain background.
- **View > Reload map tiles** asks again for tiles that did not come, as
  after a lost connection that left the map a blur. Tiles kept on disk
  stay until they expire, which for your own server can take days after
  you change its pictures. To see new ones sooner, close the app and
  delete the folder with the tiles:
  `%APPDATA%\aftermission\data\tiles` on Windows,
  `~/.local/share/aftermission/tiles` on Linux and
  `~/Library/Application Support/aftermission/tiles` on macOS.
- **Events**: the `MSG` texts, the `ERR` faults and `EV` events named per
  ArduPilot's tables, the mode changes and the parameter changes after
  boot, in one list in time order with a toggle per kind and a filter;
  parameter changes start hidden, since a mission upload can log dozens.
  A click on a row seeks the plot and the map to its time; the row the
  cursor has passed is highlighted, and a seek from the map or a
  parameter change scrolls the list to it, on the next switch to the
  tab when it was not showing. While the log plays, the list keeps the
  highlighted row in view; once you scroll it yourself, it stays put
  until the pointer leaves it; on a touch screen, until the next seek or
  a tap outside it.
- **Parameters**: a tab beside the events with every `PARM` name, its
  last value, its default where the log records one, and how often it
  changed after boot. A changed parameter unfolds to its history, the boot
  value first; a click on a change seeks the plot and the map to it.
  Toggles narrow the table to parameters off their default or changed
  after boot, and a filter to a name.
- **Comparing logs**: File > Compare with… opens a second log, B,
  beside the one under review, A, named in a row above the plot with a
  button that closes it and one that swaps the two. Every series on the
  plot draws B's samples too, in its color but lighter, and the readout
  gives B's value and the difference from A's. Automatic, the default,
  lines two logs that share time up by UTC, through their GPS time, and
  any others at arming; or choose at arming, at the start, by UTC, or an
  offset set by hand.
- **Several logs at once**: files dropped on the window together, or
  chosen together in the file dialog, open in the order of their names,
  2.bin before 10.bin, the first as A and the rest beside it. The command
  line takes several paths too, `aftermission a.bin b.bin c.bin`, and keeps
  the order typed. Compare with… adds several to those open. Files that
  do not open are left out, and the error names each, with the reason for
  the first five. Open recent keeps each of up to three logs opened
  together, and the first of more.
- **More than two logs**: each further Compare with… adds one, C, D and
  so on, up to 12 logs with A. One at a time is compared with A: the name
  in the row above the plot becomes a menu of the logs open, with each
  one's vehicle ID and how it lines up, and a click compares another. Make
  A reviews the compared log in A's place. Opening another log as A closes
  the others, so the logs open are always chosen together.
- **Lining up more than two**: the alignment chosen is for all of them.
  Automatic takes them as a set: logs that share time go by UTC, also
  through one another, so vehicles launched in turn stay in step. Logs
  that share no time with those, such as another day's, move as a group:
  the first of them to arm goes at A's arming, and the rest, marked By
  group, keep step with it. Make A does not change how the groups line up:
  they go by the log opened as A until it closes or an alignment is
  chosen. The other choices line each log up with A alone, and an offset
  set by hand moves its log alone.
- **The compared log in the other panels**, called B here; the app uses its
  own letter, such as Only in C while C is compared. With two logs open,
  the parameter table shows B's values beside A's, and Differences narrows
  it to the parameters both logs have whose values differ at boot or at the
  end. What it leaves out waits in a menu after the count, such as "2
  more", each kind to add: the names only one log has; the values the
  autopilot learns by itself from flight to flight, such as the hover
  throttle; and, where the logs are of two vehicles, each vehicle's own
  calibration, serial numbers and ID. Two logs are of two vehicles where
  their boards' serial numbers differ or, with a log that names none, their
  vehicle IDs. What B logs and A does not, such as a newer firmware's
  messages and fields or those a logging setting adds, is listed under A's
  types as Only in B, to plot from B alone. With two logs open, the events
  list can take B's events in at their places, and a second lane over the
  plot names B's flight modes.
- **Every open log on the map**: with two logs, B's track is beside A's in
  a lighter orange with a marker of its own. From three on, each track has
  its own color, and its marker an arrow and the log's letter. A legend in
  the corner names them, and a click on one of its rows compares that log;
  the triangle folds it. A vehicle whose log has not begun yet, or has
  ended, is a hollow ring where its track starts or ends; with two logs,
  A is too. A click on any track seeks to that log's time there.
- **Every open log's events and modes**: from three logs on, the events
  list has them all in time order, each row with its log's letter in the
  color of its track. A menu beside the tabs narrows it to A's events, or
  to A's and the compared log's. Hovering a row of another log names its
  vehicle and file, and a click seeks to it. Over the plot, each log's
  flight modes have a lane that starts with its letter; where the plot is
  too low for that many, A and the compared log keep theirs.
- **Every open log's parameters**: from three logs on, the parameter table
  compares A with all of them. Its Differs column has the letter of each
  log whose value differs from A's, or A's alone where all the others agree
  against it. An outlined letter marks a log that lacks a parameter A has,
  or has one A lacks. Differences narrows it to what differs in any log,
  with the same menu after the count. A click on a row unfolds it to A's
  history, if it changed, and to each log that differs, changed it, or has
  it when A doesn't (or the other way around), with its vehicle ID and its
  value. Hovering a row tells the values too. A menu beside the tabs puts
  the compared log's values beside A's instead.
- **Playback**: the bar under the plot plays the log back at 0.25 to 60
  times its pace, 5 at first, steps a second back or forward (ten with
  Shift), and scrubs with its slider; Space, Left, Right, `[` and `]` do
  the same while no field or control has the keyboard. With several logs
  open it starts where A does and goes on to the end of the last one, and
  the slider and the time beside it cover them all, from the start of the
  first; time that no log covers is skipped. While A has nothing to show,
  the whole view of the plot is the logs playing then. The plot's
  readout, the map's markers and the events list's highlight move along
  with the playhead, and a click on the plot puts the playhead there. A
  zoomed plot turns to the next page as the playhead nears its edge, and
  a view moved away from it by hand stays. With Follow on, the map
  centers on A's vehicle as it nears the map's edge, or on the compared
  log's when A has no track, until the map is moved by hand. Playback
  pauses while an export's window is open.
- **CSV export** (File > Export) of the series on the plot: one row per
  sample time, one column per series, a cell empty where a series has no
  sample at that time, and nothing interpolated. A `time_s` column in
  seconds since boot and, when the log has a GPS clock, a `utc` column in
  ISO 8601 to the microsecond come first. Each value prints with the
  fewest digits that read back as it: a whole number scaled by a power of
  ten as the decimal it stands for, and a float32 field as the float32 the
  log stored, divided by that power when it has one. The
  whole log, or only the time range in view when the plot is zoomed.
  Series hidden through the legend stay out.
- **Track export** (File > Export) as GPX or KML: the tracks of every open
  log in one file, or A's alone, whole or only the time range in view,
  with every point or about one a second for a smaller file. Of several,
  each is named with its log's letter. Where a log has no point for more
  than 5 seconds its track is cut, and no line is drawn across.
  - **GPX**, for QGIS and most map programs, has the position, the height
    above sea level and the UTC time of every point, but no color. The
    times are each log's own, however the logs are lined up here. A log
    without a GPS clock has no times to write.
  - **KML**, for Google Earth, has the path at the height flown, without
    times, each log's in a color of its own. Look at it in the satellite
    view, since the plain map has no terrain. Google Earth's ground can be
    some meters off the log's, so the line may float a little or be hidden
    under the ground where the vehicle stood. A Rover's or Sub's track is
    laid on the ground for that reason.
- **Parameter file export** (File > Export) as a `.param` file of
  `NAME,VALUE` lines, which Mission Planner and MAVProxy load: each
  parameter's last value in the log, or its value at boot.
- **Parquet export** (File > Export) of the whole log, one Snappy-compressed
  file per message type, or per instance value, with the record index and,
  when the log has a GPS clock, a UTC timestamp column. The files go into
  a new folder named after the log inside the folder chosen, never over
  an earlier export; an export that fails leaves nothing behind. Built by
  default through the `parquet` feature; `--no-default-features` leaves
  it and the Arrow dependency tree out.
- **A failed export leaves the file that was there** (desktop): a CSV, GPX,
  KML or `.param` file is written beside its target and moved over it
  only when complete.
- **Closing during an export asks twice** (desktop): the first close while one
  writes is held with a notice, and a second close quits anyway.
- **Preferences** persist: theme, time axis, mode bands, which panels are
  open and which tab the bottom one shows, map tiles and the server they
  come from, the playback speed and Follow, how the other logs line up
  with the first, the recent files and the export folder.

A plot set up on one log carries over when another opens: series the new
log also has are re-read, the rest are dropped.

## In the browser

The same app builds for the web and runs as a page, which is online at
[aftermission.poholos.com](https://aftermission.poholos.com/),
built from the latest `main`; its [demo
flight](https://aftermission.poholos.com/?demo) opens with the
page. What differs there:

- **In a narrow window** the side panel and the map take turns beside the
  plot, and on a phone each takes the plot's place. Fields and Map beside
  the menus switch between them. In a short one, such as a phone held
  sideways, the events and parameters take turns with the plot, by an
  Events button in the same place. The demo fleet opens with the map in
  front in a narrow window; any other log leaves the window as you had
  it.
- **The log stays in the browser.** A file chosen through File > Open, or
  dropped on the page, is read into memory and indexed there; nothing is
  uploaded anywhere. The page holds while a log is indexed, longer for a
  large one, with the status line saying so first. There is no
  list of recent files, since the browser gives no path to open again.
  Files chosen or dropped together are read first and then indexed one
  by one, with the status line counting them. No more are read than there
  is room for, the first by name, and when one of those does not open, no
  other is read in its stead.
- **Exports download.** CSV, GPX, KML and `.param` files go to the
  browser's downloads folder, or wherever it asks, and replace nothing:
  the browser names a second one of the same name itself. The export runs
  to its end before the page draws again, so a tab cannot be closed
  partway, and there is no second close to ask for. The Parquet export is
  desktop only: its dependency tree and its folder picker have no place in
  a page.
- **Map tiles** come from OpenStreetMap through the browser, with the
  browser's own cache and user agent. The log is not uploaded, but the
  tiles asked for show their server the area flown; View > Map tiles
  turns them off, before a log is open as well. View > Tile server names
  another server here too, if it allows other sites to read its tiles
  (CORS) and its address starts with `https`. A server on your own
  network needs the desktop app.
- **Memory.** While a log is read, the browser holds it twice, once as
  the file it read and once in the app's memory, and the app's model on
  top; a wasm program's memory tops out at 4 GB. Logs of a few hundred
  megabytes are the practical ceiling in a page, for all the logs open
  together: every log beside A is held until it is closed, and all of
  them while a new A is read. Files opened together are all read before
  the first of them opens, so for a moment the page holds them beside the
  logs they replace. The desktop app holds each open log once, with the
  same model on top, so it is bounded by the machine's memory rather than
  by wasm's 4 GB.
- **`?webgl`** on the page's address makes the app draw through WebGL 2
  instead of WebGPU, for a browser whose WebGPU draws wrong.
- **`?demo`** on the page's address opens the demo flight as the page
  loads; File > Open demo log opens it later, and the start screen has
  a Try the demo button.
  The page holds for a moment while the flight is generated and indexed.
- **`?compare`** opens the demo pair instead, the two flights side by
  side, and wins over `?demo`; File > Open demo pair opens it later. The
  page holds about twice as long, for two flights.
- **`?fleet`** opens the demo fleet, six vehicles on one mission, and wins
  over both; File > Open demo fleet opens it later. The page holds longer
  again, for six flights.

## Building and running

The toolchain's minor release is set in `rust-toolchain.toml`; `rustup
update` brings its patch releases.

```bash
cargo run --release -- path/to/flight.bin
```

A release build on Windows opens no console window, so its log shows
nowhere unless redirected: `aftermission flight.bin > aftermission.log`
writes it to a file, with `RUST_LOG` as usual. A debug build (`cargo
run`) keeps the console.

On Linux the build needs a C compiler and no system development
libraries: `build-essential` on Debian or Ubuntu is enough. The app
loads X11 or Wayland and xkbcommon when it starts, and the file dialogs
ask the desktop portal over D-Bus.

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo clippy --workspace --all-targets --no-default-features -- -D warnings
cargo test --workspace --no-default-features
cargo deny check
```

The tests build their logs with dflog's writer, so no flight data is in the
repository.

### The web build

[trunk](https://trunkrs.dev) builds the page; `Trunk.toml` at the root
leaves the `parquet` feature out and serves on `127.0.0.1:8081`.

```bash
rustup target add wasm32-unknown-unknown
cargo binstall trunk   # or: cargo install trunk --locked
trunk serve
trunk build --release
```

The release bundle lands in `dist/`.

## License

Aftermission is licensed under the GNU Affero General Public License,
version 3.0 only, and is also available under a commercial license; see
[LICENSING.md](LICENSING.md). The dflog parser it is built on is a separate
project under `MIT OR Apache-2.0`.
