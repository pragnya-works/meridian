# Focused fuzz target

`update_manifest` fuzzes the attacker-controlled update manifest parser before
signature verification. CI runs the corpus on nightly for a bounded time each
week; do not add broad serde or UI fuzz targets without a specific trust
boundary.
