# Connect to another computer

Settings, Connection has both sides of a remote connection. The server button in the sidebar footer leads there too:
`Add host…` and `Access from anywhere…`.

| You want to | Do this |
| --- | --- |
| Reach a computer on the same network | Under `On this network`, click `Pair` and enter the 6-digit PIN that it shows. This sets up a direct encrypted connection and, unless you turn it off, the relay. |
| Reach a computer anywhere | On that computer, turn on `Access from anywhere` and click `Copy pairing link`. Here, paste the link under `From anywhere` and click `Connect`. |
| Open this computer on a phone | Turn on `Access from anywhere`, click `Show QR code` and scan it. |
| Fix a host marked `Needs pairing link` | Click `Paste pairing link` and paste a new link from that computer. |

A pairing link holds the key of the daemon. Anyone who has it can control that computer, so keep it private.

The link field accepts `relay://` links, links with `#offer=` or `#connect=`, and `ws://` or `wss://` addresses of a
daemon. Before anything connects, it shows the host, the route, the encryption and the fingerprint of the key. Compare
the fingerprint with the one at the top of the Connection page on the other computer. The address of a relay alone, such
as `wss://relay.paseo.sh/ws`, has no key and is refused.

The relay switch needs a daemon that supports `daemon.relay.set`. For others the page shows the command to run.
