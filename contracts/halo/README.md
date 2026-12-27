# Halo contracts

`interactive_v1.json` is an exact copy of `docs/conformance/interactive_v1.json` in the Halo repository: room events, and the state every Halo client must read from them. Never edit it here.

- Copied at Halo commit `072a7ae8`; the file last changed in `cbff3f62`.
- To refresh: copy the file again, update the commits above, and run the backend tests. `interface/channels/matrix/halo/conformance.rs` compares every case, so a rule that changed in Halo fails there.

`bot_operations.json` is what the bot sends, in the form of Halo's own cases, with the state Halo's rules must reach. It is ours to edit; `interface/channels/matrix/halo/bot_operations.rs` checks both halves. Halo can run it too: `via` is a field it does not know and ignores.

`currency_decimals.json` is how many decimals iOS gives each currency, which is how Halo reads a ledger's amounts; a ledger does not store it. `domain/shared_objects/currency.rs` must agree with it or show no amounts. Measured on macOS with `swift <file>`:

```swift
import Foundation
var decimals: [String: Int] = [:]
for currency in Locale.Currency.isoCurrencies {
  let formatter = NumberFormatter()
  formatter.numberStyle = .currency
  formatter.currencyCode = currency.identifier
  decimals[currency.identifier] = formatter.maximumFractionDigits
}
let json = try! JSONSerialization.data(withJSONObject: decimals, options: [.sortedKeys, .prettyPrinted])
print(String(data: json, encoding: .utf8)!)
```
