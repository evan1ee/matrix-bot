# Halo contracts

`interactive_v1.json` is an exact copy of `docs/conformance/interactive_v1.json` in the Halo repository: room events, and the state every Halo client must read from them. Never edit it here.

- Copied at Halo commit `072a7ae8`; the file last changed in `cbff3f62`.
- To refresh: copy the file again, update the commits above, and run the backend tests. `interface/channels/matrix/halo/conformance.rs` compares every case, so a rule that changed in Halo fails there.
