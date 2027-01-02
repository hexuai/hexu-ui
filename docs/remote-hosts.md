# Connect to another computer

Settings, Connection has both sides of a remote connection. The server button in the sidebar footer leads there too:
`Add host…` and `Access from anywhere…`.

| You want to | Do this |
| --- | --- |
| Reach a computer on the same network | Under `On this network`, click `Pair` and enter the 6-digit PIN that it shows. This sets up a direct encrypted connection and, unless you turn it off, the relay. |
| Reach a computer anywhere | On that computer, turn on `Access from anywhere` and click `Copy pairing link`. Here, paste the link under `From anywhere` and click `Connect`. |
| Open this computer on a phone | Turn on `Access from anywhere`, click `Show QR code` and scan it. |
| Switch to a saved computer | Under `Saved remotes`, click `Switch` if it is online, `Sign in` if it needs its password, or `Connect`. `Use local daemon` at the top of the page leads back. |
| Name the local daemon | While connected to it, change `Display name` at the top of the page. An empty name restores `Local daemon`. |
| Fix a host marked `Needs pairing link` | Click `Paste pairing link` and paste a new link from that computer. |

## See and switch the computer of a tool

With another saved host, the tab bar of Settings and of every tool names the computer that the window is at. Click the
name to switch. The whole window moves to that computer, and the page stays open. The header of the page repeats the
name with the state of the connection and the hostname.

Agents of Bug reports work only on this computer. While the window is at another one, the name has a warning there.

## List several computers together

With two or more saved hosts, open the selector above the workspace list and choose **All hosts**. The list then has the
workspaces of every computer, with the same grouping, sorting and search as those of one. Related workspaces are not
bundled there.

- **Projects:** a folder with the same path on several computers is one project. Paths are compared below the home
  folder, so `/home/ana/code/app` and `/Users/ana/code/app` are both `~/code/app`.
- **Hosts of a project:** point at a project that is on several computers and click the link button. Clear the check mark
  of a computer to give it a header of its own, or use **Split all** and **Join all**. This changes only that project.
- **Names:** rows from another computer carry its name, or the header above them does. Click one to open the workspace on that computer.
- **Choice of computers:** under **Shown together**, clear the check mark of a computer to leave it out. This also closes
  its connection, unless you opened that computer before in this window.
- **Actions:** archive, pin, rename and the `+` of a project work on the open computer. Open a workspace of another
  computer first to change it. **Ctrl+1** to **Ctrl+9** open the workspaces of the open computer.

Choose one computer in the selector to return to its own list.

If a computer shows **Sign in** above the list, select it and enter its daemon password in the prompt.
Hexu remembers that sign-in for the current window.

A pairing link holds the key of the daemon. Anyone who has it can control that computer, so keep it private.

The link field accepts `relay://` links, links with `#offer=` or `#connect=`, and `ws://` or `wss://` addresses of a
daemon. Before anything connects, it shows the host, the route, the encryption and the fingerprint of the key. Compare
the fingerprint with the one at the top of the Connection page on the other computer. The address of a relay alone, such
as `wss://relay.paseo.sh/ws`, has no key and is refused.

The relay switch needs a daemon that supports `daemon.relay.set`. For others the page shows the command to run.
