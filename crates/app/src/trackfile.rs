//! Export of the track as a file for other map programs: GPX, with a time
//! at every point, or KML, the path alone for Google Earth.
//!
//! Both hold the points the log has, none made up between them. Where the
//! recording stopped the track is cut into parts, so that no line is drawn
//! where nothing was recorded.

use std::io::{self, Write};
use std::ops::RangeInclusive;
use std::sync::Arc;

use crate::letter::Letter;
use crate::model::LoadedLog;
use crate::modes::Vehicle;
use crate::timefmt;
use crate::worker;

/// The longest two points are apart in time, in seconds, for the track to
/// go on from one to the other; past it a new part starts.
const LONGEST_STEP: f64 = 5.0;

/// The least time between two points of a thinned track, in seconds. A
/// little under the second asked for: logged times wander by some
/// milliseconds, and a point that comes early by one is not to be passed
/// over for the next.
const THINNED_STEP: f64 = 0.95;

/// The kinds of file a track is written as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Format {
    /// Position, height and time of every point.
    #[default]
    Gpx,
    /// The path in color, without times: Google Earth on the web does not
    /// draw KML's tracks with times, only its plain lines.
    Kml,
}

impl Format {
    /// What the format is called, in the save dialog too.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Format::Gpx => "GPX",
            Format::Kml => "KML",
        }
    }

    /// The extension of its files.
    #[must_use]
    pub fn extension(self) -> &'static str {
        match self {
            Format::Gpx => "gpx",
            Format::Kml => "kml",
        }
    }
}

/// Which of a track's points are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Spacing {
    /// Every one the log has.
    #[default]
    Every,
    /// About one a second, and the ends of each part.
    Second,
}

/// How a KML's line stands to the ground.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Heights {
    /// At the meters above sea level the log has.
    Flown,
    /// Along the ground. The map program's ground can be some meters above
    /// the one the vehicle was on, and a line under it is not drawn, so one
    /// that is near the ground all along could be lost whole.
    Ground,
}

impl Heights {
    fn of(vehicle: Vehicle) -> Heights {
        match vehicle {
            Vehicle::Rover | Vehicle::Sub => Heights::Ground,
            Vehicle::Copter
            | Vehicle::Plane
            | Vehicle::Tracker
            | Vehicle::Blimp
            | Vehicle::Unknown => Heights::Flown,
        }
    }

    /// KML's name for it.
    fn mode(self) -> &'static str {
        match self {
            Heights::Flown => "absolute",
            Heights::Ground => "clampToGround",
        }
    }
}

/// A log's track about to be written.
#[derive(Debug, Clone)]
pub struct TrackFile {
    pub log: Arc<LoadedLog>,
    pub format: Format,
    /// Only the points in this range of the log's time, when set: the
    /// plot's view.
    pub range: Option<RangeInclusive<f64>>,
    pub spacing: Spacing,
}

impl TrackFile {
    /// How many points the file will hold.
    #[must_use]
    pub fn points(&self) -> usize {
        self.parts().iter().map(Vec::len).sum()
    }

    /// About how large a file of `points` points is, in bytes. A point
    /// takes nearly the same room in every log, so this is its usual length
    /// times their number.
    #[must_use]
    pub fn about_bytes(&self, points: usize) -> usize {
        points
            * match (self.format, self.log.time_base) {
                (Format::Gpx, Some(_)) => 108,
                (Format::Gpx, None) => 68,
                (Format::Kml, _) => 30,
            }
    }

    /// The name to offer for the file: `flight.gpx`, or
    /// `flight_12-30s.gpx` for a range of the log's time.
    #[must_use]
    pub fn file_name(&self) -> String {
        worker::export_name(&self.log.name, self.range.as_ref(), self.format.extension())
    }

    /// Write the file to `out`, and return the number of points in it.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn write(&self, out: &mut impl Write) -> io::Result<usize> {
        let parts = self.parts();
        writeln!(out, r#"<?xml version="1.0" encoding="UTF-8"?>"#)?;
        match self.format {
            Format::Gpx => self.write_gpx(&parts, out)?,
            Format::Kml => self.write_kml(&parts, out)?,
        }
        Ok(parts.iter().map(Vec::len).sum())
    }

    /// The places in the track of the points to write, part by part: those
    /// the format has no use for are left out first, then the rest is cut
    /// where the recording stopped, and only then thinned, so that thinning
    /// never makes a gap.
    fn parts(&self) -> Vec<Vec<usize>> {
        let times = &self.log.track.times;
        let mut parts: Vec<Vec<usize>> = Vec::new();
        let mut last: Option<f64> = None;
        for i in (0..times.len()).filter(|&i| self.takes(i)) {
            // time goes back where a log's clock started over
            let goes_on =
                last.is_some_and(|last| (0.0..=LONGEST_STEP).contains(&seconds(last, times[i])));
            match parts.last_mut() {
                Some(part) if goes_on => part.push(i),
                _ => parts.push(vec![i]),
            }
            last = Some(times[i]);
        }
        if self.format == Format::Kml {
            // a line needs two
            parts.retain(|part| part.len() > 1);
        }
        if self.spacing == Spacing::Second {
            for part in &mut parts {
                thin(part, times);
            }
        }
        parts
    }

    /// Whether the track's point at `i` belongs in the file.
    fn takes(&self, i: usize) -> bool {
        let track = &self.log.track;
        let time = track.times[i];
        // a damaged record's stray time, or a place off the globe, which
        // neither format allows
        let sound = self
            .log
            .time_range()
            .is_some_and(|range| range.contains(&time))
            && (-90.0..=90.0).contains(&track.lats[i])
            && (-180.0..=180.0).contains(&track.lons[i]);
        let wanted = self.range.as_ref().is_none_or(|r| r.contains(&time));
        // KML takes a point without a height to be at sea level
        let placed = self.format == Format::Gpx
            || Heights::of(self.log.vehicle) == Heights::Ground
            || track.alts[i].is_finite();
        sound && wanted && placed
    }

    fn write_gpx(&self, parts: &[Vec<usize>], out: &mut impl Write) -> io::Result<()> {
        let track = &self.log.track;
        writeln!(
            out,
            r#"<gpx version="1.1" creator="Aftermission" xmlns="http://www.topografix.com/GPX/1/1">"#
        )?;
        writeln!(out, "<trk><name>{}</name>", escaped(&self.log.name))?;
        for part in parts {
            writeln!(out, "<trkseg>")?;
            for &i in part {
                let (lat, lon) = (track.lats[i], written_lon(track.lons[i]));
                write!(out, r#"<trkpt lat="{lat:.7}" lon="{lon:.7}">"#)?;
                // the format has these two in this order
                if track.alts[i].is_finite() {
                    write!(out, "<ele>{:.2}</ele>", track.alts[i])?;
                }
                if let Some(base) = self.log.time_base {
                    let time = timefmt::iso_stamp(base, track.times[i]);
                    write!(out, "<time>{time}</time>")?;
                }
                writeln!(out, "</trkpt>")?;
            }
            writeln!(out, "</trkseg>")?;
        }
        writeln!(out, "</trk>\n</gpx>")
    }

    fn write_kml(&self, parts: &[Vec<usize>], out: &mut impl Write) -> io::Result<()> {
        let name = escaped(&self.log.name);
        writeln!(
            out,
            "<kml xmlns=\"http://www.opengis.net/kml/2.2\">\n<Document>"
        )?;
        match (parts, Heights::of(self.log.vehicle)) {
            ([], _) => {}
            ([part], _) => self.write_placemark(&name, &[part], out)?,
            (_, Heights::Flown) => {
                let parts: Vec<&[usize]> = parts.iter().map(Vec::as_slice).collect();
                self.write_placemark(&name, &parts, out)?;
            }
            // Google Earth on the web joins the lines of one item on the
            // ground, across the gaps between them, so each is its own
            (_, Heights::Ground) => {
                writeln!(out, "<Folder><name>{name}</name>")?;
                for (n, part) in parts.iter().enumerate() {
                    self.write_placemark(&format!("part {}", n + 1), &[part], out)?;
                }
                writeln!(out, "</Folder>")?;
            }
        }
        writeln!(out, "</Document>\n</kml>")
    }

    /// One item of a KML, called `name`, which is XML already: a line for
    /// each of `parts`.
    fn write_placemark(
        &self,
        name: &str,
        parts: &[&[usize]],
        out: &mut impl Write,
    ) -> io::Result<()> {
        let track = &self.log.track;
        let mode = Heights::of(self.log.vehicle).mode();
        writeln!(out, "<Placemark><name>{name}</name>")?;
        writeln!(
            out,
            "<Style><LineStyle><color>{}</color><width>4</width></LineStyle></Style>",
            kml_color(Letter::A.color())
        )?;
        let several = parts.len() > 1;
        if several {
            writeln!(out, "<MultiGeometry>")?;
        }
        for part in parts {
            writeln!(
                out,
                "<LineString><altitudeMode>{mode}</altitudeMode><coordinates>"
            )?;
            for &i in *part {
                let (lat, lon) = (track.lats[i], written_lon(track.lons[i]));
                write!(out, "{lon:.7},{lat:.7}")?;
                if track.alts[i].is_finite() {
                    write!(out, ",{:.2}", track.alts[i])?;
                }
                writeln!(out)?;
            }
            writeln!(out, "</coordinates></LineString>")?;
        }
        if several {
            writeln!(out, "</MultiGeometry>")?;
        }
        writeln!(out, "</Placemark>")
    }
}

/// A file's size as the export's window says it: `48 KB`, and from 1 MB on
/// `3.2 MB`. Never less than 1 KB.
#[must_use]
pub fn size_text(bytes: usize) -> String {
    // rounded first, so 999,900 bytes are 1.0 MB and not 1000 KB
    let kilobytes = (bytes as f64 / 1e3).round().max(1.0);
    if kilobytes < 1e3 {
        format!("{kilobytes} KB")
    } else {
        format!("{:.1} MB", kilobytes / 1e3)
    }
}

/// The seconds from `a` to `b`, to the microsecond a log stores: the
/// difference of two times an exact 5 s apart is else a hair off.
fn seconds(a: f64, b: f64) -> f64 {
    ((b - a) * 1e6).round() / 1e6
}

/// Leave of `part`, places in `times`, its first, then each at least
/// [`THINNED_STEP`] after the one kept before it, and its last.
fn thin(part: &mut Vec<usize>, times: &[f64]) {
    let end = part.last().copied();
    let mut kept: Option<usize> = None;
    part.retain(|&i| {
        let keep = Some(i) == end
            || kept.is_none_or(|kept| seconds(times[kept], times[i]) >= THINNED_STEP);
        if keep {
            kept = Some(i);
        }
        keep
    });
}

/// A longitude as it is written: 180 is -180, the same place, since GPX
/// stops short of it, and so is one that would round to it.
fn written_lon(lon: f64) -> f64 {
    if (lon * 1e7).round() >= 180e7 {
        -180.0
    } else {
        lon
    }
}

/// `color` as KML has it: alpha, blue, green and red in hexadecimal.
fn kml_color(color: egui::Color32) -> String {
    let [r, g, b, a] = color.to_srgba_unmultiplied();
    format!("{a:02x}{b:02x}{g:02x}{r:02x}")
}

/// `text` for the inside of an XML element. A control character, which a
/// file name may hold on Linux and macOS, prints as `?`, and so do the two
/// other characters XML has no way to write.
fn escaped(text: &str) -> String {
    let mut xml = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => xml += "&amp;",
            '<' => xml += "&lt;",
            '>' => xml += "&gt;",
            '\u{FFFE}' | '\u{FFFF}' => xml.push('?'),
            c if c.is_control() => xml.push('?'),
            c => xml.push(c),
        }
    }
    xml
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::{self, Flight};
    use crate::model::testlog;
    use dflog::Log;
    use dflog::time::TimeBase;

    /// A log of a copter without a GPS clock, with points at `times`, each
    /// 0.0001 degrees north and east of the one before and 500 m up. Its
    /// first record is at 0.5 s.
    fn log(times: &[f64]) -> LoadedLog {
        let points: Vec<(f64, f64, f64)> = (0..)
            .zip(times)
            .map(|(i, &t)| {
                let step = 1e-4 * f64::from(i);
                (t, 47.0 + step, 8.0 + step)
            })
            .collect();
        let bytes = testlog::track_bytes(&points);
        let mut log = LoadedLog::build(Log::from_source(bytes.into()), "flight.bin".into());
        assert_eq!(log.track.len(), times.len());
        log.vehicle = Vehicle::Copter;
        log
    }

    /// The whole of `log`'s track as `format`.
    fn whole(log: LoadedLog, format: Format) -> TrackFile {
        TrackFile {
            log: Arc::new(log),
            format,
            range: None,
            spacing: Spacing::Every,
        }
    }

    /// What `file` writes, once its count is found to be what it said.
    fn text(file: &TrackFile) -> String {
        let mut out = Vec::new();
        let written = file.write(&mut out).unwrap();
        assert_eq!(written, file.points());
        let text = String::from_utf8(out).unwrap();
        let lines = match file.format {
            Format::Gpx => text.matches("<trkpt ").count(),
            Format::Kml => text.lines().filter(|l| !l.starts_with('<')).count(),
        };
        assert_eq!(lines, written);
        text
    }

    /// The times of the points `file` holds, part by part.
    fn kept(file: &TrackFile) -> Vec<Vec<f64>> {
        let track = &file.log.track;
        let times = |part: Vec<usize>| part.into_iter().map(|i| track.times[i]).collect();
        file.parts().into_iter().map(times).collect()
    }

    #[test]
    fn a_gpx_has_the_place_height_and_time_of_every_point() {
        let mut log = log(&[1.0, 1.5, 9.25]);
        // 2023-11-14 22:13:20 UTC at 0.5 s of board time
        log.time_base = Some(TimeBase {
            gps_start_unix_ms: 1_700_000_000_000,
            ms_offset: 500,
        });
        log.track.alts[1] = -0.456;
        assert_eq!(
            text(&whole(log, Format::Gpx)),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<gpx version="1.1" creator="Aftermission" xmlns="http://www.topografix.com/GPX/1/1">
<trk><name>flight.bin</name>
<trkseg>
<trkpt lat="47.0000000" lon="8.0000000"><ele>500.00</ele><time>2023-11-14T22:13:20.500000Z</time></trkpt>
<trkpt lat="47.0001000" lon="8.0001000"><ele>-0.46</ele><time>2023-11-14T22:13:21.000000Z</time></trkpt>
</trkseg>
<trkseg>
<trkpt lat="47.0002000" lon="8.0002000"><ele>500.00</ele><time>2023-11-14T22:13:28.750000Z</time></trkpt>
</trkseg>
</trk>
</gpx>
"#
        );
    }

    #[test]
    fn a_gpx_says_nothing_of_a_height_or_a_time_the_log_has_not() {
        let mut log = log(&[1.0, 2.0]);
        log.track.alts[0] = f64::NAN;
        let text = text(&whole(log, Format::Gpx));
        assert!(text.contains(
            "<trkpt lat=\"47.0000000\" lon=\"8.0000000\"></trkpt>\n\
             <trkpt lat=\"47.0001000\" lon=\"8.0001000\"><ele>500.00</ele></trkpt>\n"
        ));
    }

    #[test]
    fn a_kml_is_a_line_in_color_at_the_height_flown() {
        assert_eq!(
            text(&whole(log(&[1.0, 1.5]), Format::Kml)),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<kml xmlns="http://www.opengis.net/kml/2.2">
<Document>
<Placemark><name>flight.bin</name>
<Style><LineStyle><color>ff288cff</color><width>4</width></LineStyle></Style>
<LineString><altitudeMode>absolute</altitudeMode><coordinates>
8.0000000,47.0000000,500.00
8.0001000,47.0001000,500.00
</coordinates></LineString>
</Placemark>
</Document>
</kml>
"#
        );
    }

    #[test]
    fn a_kml_of_several_parts_stays_one_item() {
        // the point alone in the middle makes no line
        let file = whole(log(&[1.0, 2.0, 10.0, 20.0, 21.0]), Format::Kml);
        assert_eq!(kept(&file), [[1.0, 2.0], [20.0, 21.0]]);
        assert_eq!(
            text(&file),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<kml xmlns="http://www.opengis.net/kml/2.2">
<Document>
<Placemark><name>flight.bin</name>
<Style><LineStyle><color>ff288cff</color><width>4</width></LineStyle></Style>
<MultiGeometry>
<LineString><altitudeMode>absolute</altitudeMode><coordinates>
8.0000000,47.0000000,500.00
8.0001000,47.0001000,500.00
</coordinates></LineString>
<LineString><altitudeMode>absolute</altitudeMode><coordinates>
8.0003000,47.0003000,500.00
8.0004000,47.0004000,500.00
</coordinates></LineString>
</MultiGeometry>
</Placemark>
</Document>
</kml>
"#
        );
        // a GPX has room for that point
        let gpx = TrackFile {
            format: Format::Gpx,
            ..file
        };
        assert_eq!(gpx.points(), 5);
        assert_eq!(text(&gpx).matches("<trkseg>").count(), 3);
    }

    #[test]
    fn a_rover_or_sub_lies_on_the_ground_with_an_item_a_part() {
        for vehicle in [Vehicle::Rover, Vehicle::Sub] {
            let mut log = log(&[1.0, 2.0, 20.0, 21.0]);
            log.vehicle = vehicle;
            log.track.alts[1] = f64::NAN;
            assert_eq!(
                text(&whole(log, Format::Kml)),
                r#"<?xml version="1.0" encoding="UTF-8"?>
<kml xmlns="http://www.opengis.net/kml/2.2">
<Document>
<Folder><name>flight.bin</name>
<Placemark><name>part 1</name>
<Style><LineStyle><color>ff288cff</color><width>4</width></LineStyle></Style>
<LineString><altitudeMode>clampToGround</altitudeMode><coordinates>
8.0000000,47.0000000,500.00
8.0001000,47.0001000
</coordinates></LineString>
</Placemark>
<Placemark><name>part 2</name>
<Style><LineStyle><color>ff288cff</color><width>4</width></LineStyle></Style>
<LineString><altitudeMode>clampToGround</altitudeMode><coordinates>
8.0002000,47.0002000,500.00
8.0003000,47.0003000,500.00
</coordinates></LineString>
</Placemark>
</Folder>
</Document>
</kml>
"#
            );
        }
        // one part is an item by itself
        let mut single = log(&[1.0, 2.0]);
        single.vehicle = Vehicle::Rover;
        let single = text(&whole(single, Format::Kml));
        assert!(!single.contains("<Folder>") && single.contains("<name>flight.bin</name>"));
        assert!(single.contains("clampToGround"));
    }

    #[test]
    fn any_other_vehicle_is_at_the_height_flown() {
        for vehicle in [
            Vehicle::Plane,
            Vehicle::Tracker,
            Vehicle::Blimp,
            Vehicle::Unknown,
        ] {
            let mut log = log(&[1.0, 2.0, 20.0, 21.0]);
            log.vehicle = vehicle;
            let text = text(&whole(log, Format::Kml));
            assert_eq!(text.matches("absolute").count(), 2, "{vehicle:?}");
            assert!(!text.contains("<Folder>"), "{vehicle:?}");
        }
    }

    #[test]
    fn a_kml_at_the_height_flown_leaves_out_a_point_without_one() {
        let without = |gone: &[usize], format| {
            let mut log = log(&[1.0, 2.0, 3.0]);
            for &i in gone {
                log.track.alts[i] = f64::NAN;
            }
            whole(log, format)
        };
        let one = without(&[1], Format::Kml);
        assert_eq!(kept(&one), [[1.0, 3.0]]);
        text(&one);
        assert_eq!(without(&[0, 1, 2], Format::Kml).points(), 0);
        let gpx = without(&[0, 1, 2], Format::Gpx);
        assert_eq!(gpx.points(), 3);
        assert!(!text(&gpx).contains("<ele>"));
    }

    #[test]
    fn a_part_ends_after_five_seconds_without_a_point_or_where_time_goes_back() {
        // an exact 5 s, but for how the two are stored
        let (from, to) = (4.012, 9.012);
        assert!(to - from > 5.0);
        for format in [Format::Gpx, Format::Kml] {
            let of = |times: &[f64]| kept(&whole(log(times), format));
            assert_eq!(of(&[1.0, from, to]), [[1.0, from, to]]);
            assert_eq!(
                of(&[1.0, 3.0, 8.000_001, 9.0]),
                [[1.0, 3.0], [8.000_001, 9.0]]
            );
            assert_eq!(of(&[3.0, 4.0, 2.0, 3.0]), [[3.0, 4.0], [2.0, 3.0]]);
            // two points at one time go on
            assert_eq!(of(&[1.0, 2.0, 2.0, 3.0]), [[1.0, 2.0, 2.0, 3.0]]);
        }
    }

    #[test]
    fn one_point_a_second_keeps_the_ends_of_every_part() {
        let of = |times: &[f64]| {
            let file = TrackFile {
                spacing: Spacing::Second,
                ..whole(log(times), Format::Gpx)
            };
            text(&file);
            kept(&file)
        };
        // four a second, with a gap; the last of each part stays
        assert_eq!(
            of(&[
                1.0, 1.25, 1.5, 1.75, 2.0, 2.25, 2.5, 2.75, 3.0, 3.25, 9.0, 9.25, 9.5
            ]),
            [vec![1.0, 2.0, 3.0, 3.25], vec![9.0, 9.5]]
        );
        // one that comes a little early is not passed over
        assert_eq!(of(&[0.53, 1.52, 2.51, 3.5]), [[0.53, 1.52, 2.51, 3.5]]);
        // nor one an exact 0.95 s later, but for how the two are stored
        let (from, to) = (1.06, 2.01);
        assert!(to - from < THINNED_STEP);
        assert_eq!(of(&[from, to, 3.0]), [[from, to, 3.0]]);
        assert_eq!(of(&[1.0, 1.949, 3.0]), [[1.0, 3.0]]);
        // a log slower than that keeps them all, and thinning makes no gap
        assert_eq!(of(&[1.0, 5.0, 9.0, 13.0]), [[1.0, 5.0, 9.0, 13.0]]);
        assert_eq!(of(&[1.0, 1.9, 6.5]), [[1.0, 6.5]]);
    }

    #[test]
    fn a_range_holds_its_ends_and_names_the_file() {
        let mut file = TrackFile {
            range: Some(2.0..=4.0),
            ..whole(log(&[1.0, 2.0, 3.0, 4.0, 5.0]), Format::Gpx)
        };
        assert_eq!(kept(&file), [[2.0, 3.0, 4.0]]);
        text(&file);
        assert_eq!(file.file_name(), "flight_2-4s.gpx");
        file.format = Format::Kml;
        assert_eq!(file.file_name(), "flight_2-4s.kml");
        file.range = Some(6.0..=7.0);
        assert_eq!(file.points(), 0);
        file.range = None;
        assert_eq!(file.file_name(), "flight.kml");
    }

    #[test]
    fn a_stray_time_and_a_place_off_the_globe_are_left_out() {
        for format in [Format::Gpx, Format::Kml] {
            let mut log = log(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0]);
            log.track.times[1] = 4.0e9;
            log.track.lats[2] = 91.0;
            log.track.lons[3] = -180.5;
            log.track.lons[4] = 180.0;
            log.track.lons[5] = 179.999_999_99;
            log.track.lons[6] = 179.999_999_9;
            let file = whole(log, format);
            assert_eq!(kept(&file), [[1.0, 5.0, 6.0, 7.0]]);
            let text = text(&file);
            assert_eq!(text.matches("-180.0000000").count(), 2);
            assert_eq!(text.matches("179.9999999").count(), 1);
            assert!(!text.contains("\"180.") && !text.contains("\n180."));
        }
    }

    #[test]
    fn a_name_is_escaped_for_xml() {
        assert_eq!(
            escaped("a&b <c> \"d\" 'e'\n\u{7}\u{FFFE}\u{FFFF} \u{e9}.bin"),
            "a&amp;b &lt;c&gt; \"d\" 'e'???? \u{e9}.bin"
        );
        for (format, vehicle) in [
            (Format::Gpx, Vehicle::Copter),
            (Format::Kml, Vehicle::Copter),
            (Format::Kml, Vehicle::Rover),
        ] {
            let mut log = log(&[1.0, 2.0, 20.0, 21.0]);
            log.vehicle = vehicle;
            log.name = "a&b.bin".into();
            assert!(text(&whole(log, format)).contains("<name>a&amp;b.bin</name>"));
        }
    }

    #[test]
    fn a_color_has_its_blue_before_its_red() {
        assert_eq!(
            kml_color(egui::Color32::from_rgb(0x12, 0x34, 0x56)),
            "ff563412"
        );
    }

    #[test]
    fn the_size_said_is_near_the_size_written() {
        let demo = || {
            let bytes = demo::bytes(Flight::A);
            LoadedLog::build(Log::from_source(bytes.into()), "demo.bin".into())
        };
        let mut clockless = demo();
        assert!(clockless.time_base.is_some());
        clockless.time_base = None;
        for file in [
            whole(demo(), Format::Gpx),
            whole(demo(), Format::Kml),
            whole(clockless, Format::Gpx),
        ] {
            let written = text(&file).len() as f64;
            let said = file.about_bytes(file.points()) as f64;
            assert!(
                (said / written - 1.0).abs() < 0.1,
                "{said} said, {written} written"
            );
        }
    }

    #[test]
    fn a_size_is_in_kilobytes_up_to_a_megabyte() {
        for (bytes, text) in [
            (0, "1 KB"),
            (30, "1 KB"),
            (1_499, "1 KB"),
            (48_200, "48 KB"),
            (999_499, "999 KB"),
            (999_500, "1.0 MB"),
            (1_000_000, "1.0 MB"),
            (3_171_312, "3.2 MB"),
        ] {
            assert_eq!(size_text(bytes), text, "{bytes}");
        }
    }
}
