use super::files::{byte_size, tile_detail};
use meridian_server::attachments::MAX_FILE_BYTES;
#[test]
fn tile_details_name_the_kind_and_a_readable_size() {
    assert_eq!(tile_detail("Spec – résumé.pdf", Some(39)), "PDF · 39 bytes");
    assert_eq!(tile_detail("notes.txt", Some(1)), "TXT · 1 byte");
    assert_eq!(tile_detail("archive.tar.gz", None), "GZ");
    assert_eq!(tile_detail("Makefile", Some(2)), "File · 2 bytes");
    assert_eq!(tile_detail("odd.ext with space", None), "File");
    assert_eq!(tile_detail("trailing.", None), "File");
}

#[test]
fn byte_sizes_use_binary_units_without_rounding_up_to_the_next_unit() {
    let cases = [
        (0, "0 bytes"),
        (1023, "1023 bytes"),
        (1024, "1.0 KiB"),
        (1536, "1.5 KiB"),
        (10_188, "9.9 KiB"),
        (10_189, "10 KiB"),
        (48 * 1024, "48 KiB"),
        (1023 * 1024, "1023 KiB"),
        (1023 * 1024 + 600, "1.0 MiB"),
        (1024 * 1024 - 1, "1.0 MiB"),
        (MAX_FILE_BYTES, "16 MiB"),
        (20 * 1024 * 1024 * 1024, "20 GiB"),
    ];
    for (bytes, label) in cases {
        assert_eq!(byte_size(bytes), label, "{bytes} bytes");
    }
}
