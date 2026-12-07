Per-family native recipe replay cases for `spike/test_native_recipe_replay.py`.
Each `<family>.json` holds `{"cases": [{"name", "recipe", "expect"?}], "refused": [...]}`.
Every case must replay to BinTools bytes identical to `occt_backend.from_recipe`;
`expect` adds closed-form checks (`face_types`, `volume`, `places`, `airtight`).
