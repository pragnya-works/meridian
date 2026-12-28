use serde::Serialize;
use serde_json::Value;
use serde_json::ser::{Formatter, Serializer};
use std::cell::Cell;
use std::io::{Result, Write};

const STRING: usize = 32;
const ARRAY: usize = 144;
const MAP: usize = 640;
const MAP_ENTRY: usize = 112;
const SPARE_ROOM: usize = 2;

pub(super) fn footprint<T: Serialize>(record: &T) -> usize {
    let bytes = Cell::new(SPARE_ROOM * size_of::<T>());
    let meter = Meter {
        bytes: &bytes,
        depth: 0,
    };
    let mut serializer = Serializer::with_formatter(Text(&bytes), meter);
    let _ = record.serialize(&mut serializer);
    bytes.get()
}

struct Text<'a>(&'a Cell<usize>);

impl Write for Text<'_> {
    fn write(&mut self, text: &[u8]) -> Result<usize> {
        self.0.update(|bytes| bytes + text.len());
        Ok(text.len())
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

struct Meter<'a> {
    bytes: &'a Cell<usize>,
    depth: usize,
}

impl Meter<'_> {
    fn add(&self, held: usize) -> Result<()> {
        self.bytes.update(|bytes| bytes + held);
        Ok(())
    }
}

impl Formatter for Meter<'_> {
    fn begin_string<W: ?Sized + Write>(&mut self, _: &mut W) -> Result<()> {
        self.add(STRING)
    }

    fn begin_array<W: ?Sized + Write>(&mut self, _: &mut W) -> Result<()> {
        self.add(ARRAY)
    }

    fn begin_array_value<W: ?Sized + Write>(&mut self, _: &mut W, _: bool) -> Result<()> {
        self.add(SPARE_ROOM * size_of::<Value>())
    }

    fn begin_object<W: ?Sized + Write>(&mut self, _: &mut W) -> Result<()> {
        self.depth += 1;
        self.add(if self.depth > 1 { MAP } else { 0 })
    }

    fn begin_object_key<W: ?Sized + Write>(&mut self, _: &mut W, _: bool) -> Result<()> {
        self.add(if self.depth > 1 { MAP_ENTRY } else { 0 })
    }

    fn end_object<W: ?Sized + Write>(&mut self, _: &mut W) -> Result<()> {
        self.depth -= 1;
        Ok(())
    }
}
