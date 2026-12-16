# Fixtures

What rp, the Python tool viy replaced, answered, recorded once and kept.
viy's tests hold viy to these answers; rp itself is no longer run (kb d226).
All inputs are synthetic.

- `<area>/<name>.json`: rp's outputs for scripted cases, written by
  `tools/fixtures.py` (removed; it is in the history) and read with
  `viy_testkit::fixtures::load`. Each names the rpctl commit it came from.
- `oracle/<crate>/<test>.json.gz`: rp's answer to every call one test makes,
  in order, read with `viy_testkit::oracle::Oracle::recorded`. The test
  draws its inputs from `viy_testkit::fuzz::Gen` at a fixed seed, and each
  call carries a fingerprint, so a test whose calls change fails with a
  message saying its recording no longer applies.

Neither can be recorded again. A test that needs new cases checks them
against what viy should do, written in the test.
