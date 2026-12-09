//! A chart's unit and how it writes a number: Grafana's ids (`reqps`, `ms`, `s`, `bytes`, `percent`)
//! or any text, which follows the number as written.

#[derive(Clone, Debug, PartialEq)]
pub enum Unit {
    None,
    Custom(String),
    Percent,
    Millis,
    Seconds,
    Bytes,
}

impl Unit {
    pub fn parse(text: &str) -> Unit {
        match text.trim() {
            "" => Unit::None,
            "reqps" => Unit::Custom("req/s".into()),
            "percent" | "%" => Unit::Percent,
            "ms" => Unit::Millis,
            "s" => Unit::Seconds,
            "bytes" => Unit::Bytes,
            other => Unit::Custom(other.to_owned()),
        }
    }

    /// The header's unit text.
    pub fn label(&self) -> Option<&str> {
        match self {
            Unit::None => None,
            Unit::Custom(text) => Some(text),
            Unit::Percent => Some("%"),
            Unit::Millis => Some("ms"),
            Unit::Seconds => Some("s"),
            Unit::Bytes => Some("bytes"),
        }
    }

    /// `value` to about three significant digits, for a tooltip or a table cell.
    pub fn format_value(&self, value: f64) -> String {
        let magnitude = if value == 0.0 || !value.is_finite() { 0.0 } else { value.abs().log10().floor() };
        self.format(value, 10f64.powf(magnitude - 2.0).max(1e-6))
    }

    /// `value` as an axis label. `step` is the gap between ticks: it sets how many decimals a
    /// label needs, so 0.5 steps show "1.5" and whole steps show "2".
    pub fn format(&self, value: f64, step: f64) -> String {
        match self {
            Unit::None => compact(value, step),
            Unit::Custom(unit) => format!("{} {unit}", compact(value, step)),
            Unit::Percent => format!("{}%", number(value, step)),
            Unit::Millis if value.abs() >= 1000.0 => format!("{} s", number(value / 1000.0, step / 1000.0)),
            Unit::Millis => format!("{} ms", number(value, step)),
            Unit::Seconds => seconds(value, step),
            Unit::Bytes => bytes(value, step),
        }
    }
}

impl Unit {
    /// The size of the unit `top` reads in, and its name, for units that step up (bytes to KiB, seconds to
    /// minutes). An axis writes every tick in its top tick's unit, so "50 s" never sits beside "2 min".
    fn scaled(&self, top: f64) -> Option<(f64, &'static str)> {
        let top = top.abs();
        match self {
            Unit::Millis if top >= 1000.0 => Some((1000.0, "s")),
            Unit::Millis => Some((1.0, "ms")),
            Unit::Seconds => {
                let steps: [(f64, &str); 4] = [(86400.0, "d"), (3600.0, "h"), (60.0, "min"), (1.0, "s")];
                Some(steps.iter().find(|(size, _)| top >= *size).copied().unwrap_or((0.001, "ms")))
            }
            Unit::Bytes => {
                let names = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
                let index = (0..names.len()).rev().find(|i| top >= 1024f64.powi(*i as i32)).unwrap_or(0);
                Some((1024f64.powi(index as i32), names[index]))
            }
            _ => None,
        }
    }

    /// The step size an axis reaching `top` counts in: nice steps are nice in this size (1 KiB, 1 min).
    pub fn axis_size(&self, top: f64) -> f64 {
        self.scaled(top).map_or(1.0, |(size, _)| size)
    }

    /// `value` as an axis label on an axis whose largest tick is `top`, in that tick's unit.
    pub fn format_axis(&self, value: f64, step: f64, top: f64) -> String {
        match self.scaled(top) {
            Some((size, name)) => format!("{} {name}", number(value / size, step / size)),
            None => self.format(value, step),
        }
    }
}

fn seconds(value: f64, step: f64) -> String {
    let steps: [(f64, &str); 4] = [(86400.0, "d"), (3600.0, "h"), (60.0, "min"), (1.0, "s")];
    match steps.iter().find(|(size, _)| value.abs() >= *size) {
        Some((size, name)) => format!("{} {name}", number(value / size, step / size)),
        None => format!("{} ms", number(value * 1000.0, step * 1000.0)),
    }
}

fn bytes(value: f64, step: f64) -> String {
    let names = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut size = 1.0;
    let mut index = 0;
    while index + 1 < names.len() && value.abs() >= size * 1024.0 {
        size *= 1024.0;
        index += 1;
    }
    format!("{} {}", number(value / size, step / size), names[index])
}

/// With k, M and G for thousands, millions and billions.
fn compact(value: f64, step: f64) -> String {
    let steps: [(f64, &str); 3] = [(1e9, "G"), (1e6, "M"), (1e3, "k")];
    match steps.iter().find(|(size, _)| value.abs() >= *size) {
        Some((size, suffix)) => format!("{}{suffix}", number(value / size, step / size)),
        None => number(value, step),
    }
}

/// `value` with as many decimals as `step` needs, trailing zeros dropped.
pub fn number(value: f64, step: f64) -> String {
    let decimals = (0..=6).find(|d| step.is_finite() && step > 0.0 && (step * 10f64.powi(*d)).fract().min(1.0 - (step * 10f64.powi(*d)).fract()) < 1e-6).unwrap_or(0) as usize;
    let text = format!("{value:.decimals$}");
    let text = if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.') } else { &text };
    if text == "-0" { "0".to_owned() } else { text.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grafana_ids_and_free_text_parse() {
        assert_eq!(Unit::parse("reqps"), Unit::Custom("req/s".into()));
        assert_eq!(Unit::parse("req/s"), Unit::Custom("req/s".into()));
        assert_eq!(Unit::parse("percent"), Unit::Percent);
        assert_eq!(Unit::parse("ms"), Unit::Millis);
        assert_eq!(Unit::parse("s"), Unit::Seconds);
        assert_eq!(Unit::parse("bytes"), Unit::Bytes);
        assert_eq!(Unit::parse("  "), Unit::None);
    }

    #[test]
    fn numbers_take_the_decimals_the_step_needs() {
        assert_eq!(number(1.5, 0.5), "1.5");
        assert_eq!(number(2.0, 0.5), "2");
        assert_eq!(number(0.25, 0.05), "0.25");
        assert_eq!(number(40.0, 10.0), "40");
        assert_eq!(number(-0.0, 1.0), "0");
        assert_eq!(number(12.5, 2.5), "12.5", "a step of 2.5 needs a decimal");
    }

    #[test]
    fn a_value_keeps_about_three_significant_digits() {
        assert_eq!(Unit::None.format_value(42.1), "42.1");
        assert_eq!(Unit::None.format_value(42.123), "42.1");
        assert_eq!(Unit::None.format_value(4.2123), "4.21");
        assert_eq!(Unit::None.format_value(0.0), "0");
        assert_eq!(Unit::None.format_value(1234.5), "1.23k");
        assert_eq!(Unit::Custom("req/s".into()).format_value(7.0), "7 req/s");
        assert_eq!(Unit::Percent.format_value(0.123456), "0.123%");
    }

    #[test]
    fn units_format_their_values() {
        assert_eq!(Unit::None.format(1500.0, 500.0), "1.5k");
        assert_eq!(Unit::None.format(2_000_000.0, 1e6), "2M");
        assert_eq!(Unit::Custom("req/s".into()).format(40.0, 10.0), "40 req/s");
        assert_eq!(Unit::Percent.format(12.5, 2.5), "12.5%");
        assert_eq!(Unit::Millis.format(250.0, 50.0), "250 ms");
        assert_eq!(Unit::Millis.format(1500.0, 500.0), "1.5 s");
        assert_eq!(Unit::Seconds.format(0.25, 0.05), "250 ms");
        assert_eq!(Unit::Seconds.format(90.0, 30.0), "1.5 min");
        assert_eq!(Unit::Seconds.format(7200.0, 3600.0), "2 h");
        assert_eq!(Unit::Bytes.format(0.0, 512.0), "0 B");
        assert_eq!(Unit::Bytes.format(1536.0, 512.0), "1.5 KiB");
        assert_eq!(Unit::Bytes.format(3.0 * 1024.0 * 1024.0, 1024.0 * 1024.0), "3 MiB");
    }

    #[test]
    fn an_axis_writes_every_tick_in_its_top_ticks_unit() {
        assert_eq!(Unit::Seconds.format_axis(0.0, 60.0, 360.0), "0 min");
        assert_eq!(Unit::Seconds.format_axis(120.0, 60.0, 360.0), "2 min");
        assert_eq!(Unit::Bytes.format_axis(512.0 * 1024.0, 256.0 * 1024.0, 1024.0 * 1024.0), "0.5 MiB");
        assert_eq!(Unit::Millis.format_axis(500.0, 500.0, 1500.0), "0.5 s");
        assert_eq!(Unit::None.format_axis(1500.0, 500.0, 2000.0), "1.5k", "units that do not step up format as before");
        assert_eq!((Unit::Bytes.axis_size(900_000.0), Unit::Seconds.axis_size(400.0), Unit::None.axis_size(5e6)), (1024.0, 60.0, 1.0));
    }
}
