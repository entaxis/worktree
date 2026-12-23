# Typed orders of a program

`worktree serve` lets a program that has neither a shell nor Git ask for a managed tree, ask what
became of it, and finish it. It is off by default: nothing starts it but the command itself, and it
needs a settings file. This page is the whole protocol, `orders/1`, as this service speaks it: another
service can have other orders in the same frame, and an answer names its service.

## Settings

`worktree serve --settings <file>` reads a TOML file once, at the start:

```toml
version = 1
listen = "127.0.0.1:7421"
repository = "/srv/checkouts/example"
base = "refs/remotes/origin/main"
trees = 8
filters = []
git_seconds = 300
tree_bytes = 2000000000
certificate = "/run/worktree/server.pem"
key = "/run/worktree/server.key"
client_ca = "/run/worktree/client-ca.pem"
client_name = "checkouts.example.internal"
```

| Setting | Meaning |
| --- | --- |
| `listen` | A loopback address and a port; `0` takes a free one. Any other address is refused at the start as `listen-address-not-loopback`. |
| `repository` | The primary checkout the trees belong to. An activated profile has to contain it. |
| `base` | The branch an ordered commit has to be on: the commit is its tip or an ancestor of it. |
| `trees` | How many trees of orders may stand at once, 1 or more. A finished tree stands until it is removed. |
| `filters` | The names of the content filters that may be set for the repository, `[]` for none. See [What runs on the machine](#what-runs-on-the-machine). |
| `git_seconds` | The longest one Git call of the service may take, in seconds, 1 or more. |
| `tree_bytes` | The largest tree `finish` takes, in bytes, 1 or more. See [Finish](#finish). |
| `certificate`, `key` | The service's own certificate chain and its key, PEM. |
| `client_ca` | The certificates that sign the certificate of this right, PEM. |
| `client_name` | The DNS name the client's certificate has to carry, letter for letter; upper and lower case are the same. |

Every setting is required and an unknown one is refused. Once it listens, the service prints the
address, as one line or with `--json` as one JSON object. Its standard error names, for the operator,
the reason behind each refusal. One service runs for a registry; a second one is refused as
`orders-already-served`.

The key has to be a regular file that others may neither read nor write (`mode & 0o006` is 0). Any other
is refused at the start without being read, with its path: as `key-exposed` with its mode, or as
`certificate-settings-invalid` when it is no regular file. The file's owner is not checked.

The service asks no remote and fetches no commit. A commit the repository does not hold is unknown to it.
The one thing Git may get for it is content of the ordered commit that a partial clone left out, while it
fills the tree.

## Connection

TCP on the loopback address, TLS 1.3 only. The client presents a certificate that `client_ca` signed
for client authentication, that is valid now and that carries `client_name`. Without it the handshake
fails and no octet of an order is read or answered. Sessions are not resumed, so every connection
shows the certificate again.

One certificate name is one right, and one right is one caller: every holder of such a certificate sees
and finishes the trees of every id. A wildcard stands for no name, so rights whose certificates one
authority signs stay apart.

- A handshake has 10 seconds for all of it, however often the caller sends something.
- A caller has 10 minutes to send a whole order, counted only while the service waits for one, and 10
  minutes to take an answer. The time the service works on an order counts for neither.
- 16 connections are open at once; the next one is closed. A connection counts from its opening, so a
  process of the machine without a certificate can hold a place for the 10 seconds of a handshake.
- When the process or the system has no free file descriptor, the service notes that on its standard error
  and accepts again a second later. The callers wait meanwhile. After any other lasting error of its
  listener it ends with the error, and an order it was working on goes on when it is sent again after the
  next start, as after a kill.

## Frame

One order is one JSON object on one line that ends with a line feed (`0x0A`), at most 4096 octets with
it, in UTF-8. One answer is one such line. Answers come in the order of the orders of a connection; the
service reads the next order when it has answered the one before. A longer line is answered with
`order-not-readable` and ends the connection; a caller that goes on sending may meet the end first. An
unfinished last line is no order.

### Orders

```json
{"version":1,"order":"make","id":"change-17","purpose":"dependency-refresh","commit":"0123456789abcdef0123456789abcdef01234567"}
{"version":1,"order":"look","id":"change-17"}
{"version":1,"order":"finish","id":"change-17"}
```

| Field | In | Form |
| --- | --- | --- |
| `version` | all | The number `1`. |
| `order` | all | `make`, `look` or `finish`. |
| `id` | all | 1 to 64 of `a`-`z`, `0`-`9` and `-`, the first one no `-`. It becomes the id of the tree. |
| `purpose` | `make` | The same form as `id`. |
| `commit` | `make` | The full commit id: 40 or 64 of `0`-`9` and `a`-`f`. |

The fields may come in any order. A missing, unknown or repeated field is `order-not-readable`, and so is
one that another order has or that is `null`.

### Answers

```json
{"version":1,"service":"worktree","ok":true,"order":"make","id":"change-17","state":"made","commit":"0123456789abcdef0123456789abcdef01234567","path":"/srv/trees/example/change-17"}
{"version":1,"service":"worktree","ok":true,"order":"finish","id":"change-17","state":"finished","commit":"0123456789abcdef0123456789abcdef01234567","head":"89abcdef0123456789abcdef0123456789abcdef","path":"/srv/trees/example/change-17"}
{"version":1,"service":"worktree","ok":true,"order":"look","id":"change-18","state":"refused","commit":"0123456789abcdef0123456789abcdef01234567","refusal":"commit-not-on-base"}
{"version":1,"service":"worktree","ok":false,"order":"make","id":"change-17","refusal":"id-has-other-content"}
```

The fields come in this order and without spaces: `version`, `service`, `ok`, `order`, `id`, and then with
`ok` true `state`, `commit`, `head`, `path` and `refusal`, as far as the state has them, or with `ok` false
`refusal` alone. `version` is an integer, `ok` a boolean, the others are strings. `service` is always
`worktree`; an order does not carry it. `order` and `id` are absent where the line did not hold readable
ones. A string escapes only what JSON demands.

| `state` | Answers | Meaning |
| --- | --- | --- |
| `made` | `make`, `look` | The tree stands at `path`, detached at `commit`. |
| `running` | all | An order for this id is being carried out. Look again. |
| `interrupted` | `look` | The last order was saved and did not end, and nothing works on it. Send it again; it goes on. |
| `finished` | `finish`, `look` | The tree is finished. `head` is the commit it stood at. |
| `removed` | `look` | The tree was finished or retired and is gone. |
| `refused` | `look` | The `make` was refused for good; `refusal` says why. |

| `refusal` | Answers | Meaning |
| --- | --- | --- |
| `order-not-readable` | all | The line is not an order. |
| `version-not-supported` | all | `version` is a number other than `1`. |
| `order-unknown` | all | `order` names none of the three. |
| `id-not-allowed`, `purpose-not-allowed`, `commit-not-allowed` | all | The field is not of its form. |
| `id-has-other-content` | `make` | The id was used for another purpose or commit. |
| `id-taken` | `make` | The id belongs to a tree of somebody else, or to an order for another repository. |
| `commit-unknown` | `make` | The repository holds no commit of exactly this id. |
| `commit-not-on-base` | `make` | The commit is not on the base branch. |
| `too-many-trees` | `make` | As many trees stand as `trees` allows. The same order tries again. |
| `filter-not-allowed` | `make`, `finish` | A content filter is set that `filters` does not list, or not with a command of the form below. |
| `filter-in-tree` | `make`, `finish` | The command of a listed content filter names a path in the tree. |
| `time-limit` | `make`, `finish` | A Git call took longer than `git_seconds` and was ended. The same order goes on. |
| `tree-not-made` | `make` | Git did not make the tree. The same order tries again. |
| `id-unknown` | `look`, `finish` | No order of this id was saved. |
| `tree-not-ready` | `finish` | The `make` of this id has not ended, or was refused. |
| `tree-in-use` | `finish` | A session holds a lease on the tree. |
| `tree-locked` | `finish` | Git holds a lock in the tree, or an operation is in progress. |
| `tree-too-large` | `finish` | The files of the tree are larger together than `tree_bytes`. |
| `tree-too-deep` | `finish` | The directories of the tree go deeper than Git can look. |
| `file-not-regular` | `finish` | A file of the tree that Git reads by its name is a link, a pipe or something else. |
| `tree-not-finished` | `finish` | The tree could not be proven recoverable. Nothing of it was removed. |
| `tree-gone` | `finish` | The tree was retired without an order. |
| `service-failed` | all | The service could not read or write its state. The same order goes on. |

Both lists are closed. A refusal carries no text besides its name.

## What a repeated order does

- The id is the key of an order. `make` is saved before the service acts on it, with its purpose, its
  commit and the repository.
- The same `make` gets the first answer again, octet for octet, whatever became of the tree since. It
  gets `running` while the first one is being carried out.
- `id-taken`, `commit-unknown` and `commit-not-on-base` are first answers too: they are saved, and
  another try takes a new id. After every other refusal of a `make` that was saved the order stays open,
  and `look` says `interrupted`.
- An id that was saved for another repository is not saved again: every `make` with it is `id-taken`, and
  `look` and `finish` say `id-unknown`.
- An id is never free again: no order and no command deletes a saved one.
- `finish` is saved before the service acts, and its `finished` is a first answer. A refused `finish`
  leaves the tree in work and may be sent again.
- An order goes on to its end when its connection closes.
- After a kill of the service, `look` says `interrupted`, and the same order goes on from where it was.
- An order refused as `time-limit` goes on in the same way when it is sent again.

## Finish

`finish` refuses a live lease and a Git lock, writes an archive of whatever only the tree holds, changes
and ignored files included, and marks the tree finished. It deletes nothing. The tree is removed by
`worktree gc`, which an operator applies.

It is `worktree finish --archive` with two differences:

- It asks no remote. A commit is held when a ref of the primary checkout holds it, a branch as well as
  what the last fetch saw of a remote. Every other commit goes into the archive, whose manifest says
  `remotes_asked` false. `worktree gc` asks the remotes: a tree whose commit a local branch alone holds is
  finished without an archive, and `gc` keeps it until a remote holds the commit or somebody archives it.
- It looks at the whole tree first and opens no file for it. It refuses
  - `tree-too-large`: the lengths of all files and links together are more than `tree_bytes`. Ignored files
    and build output count, although an archive leaves build output out.
  - `tree-too-deep`: Git holds one file descriptor for each level of directories and leaves out, without
    an error, what it cannot open. The levels and 64 more have to fit into the limit of the process
    (`ulimit -n`), and the path of each directory into 4095 octets.
  - `file-not-regular`: the `.git` of the tree, or a `.gitignore`, `.gitattributes`, `.gitmodules` or
    `.worktreekeep` anywhere in it, is no regular file.

None of these refusals is saved. The same `finish` tries again.

Whoever writes in a tree can make its `finish` refuse for good, for example with a named pipe or with
more than `tree_bytes`. Such a tree keeps its place among the `trees` until a person clears it.

## What runs on the machine

An ordered commit is somebody else's work, so the service lets Git start no file of it:

- No Git call of the service starts a hook, be it a file below `core.hooksPath`, one that
  `hook.<name>.command` names, or the program `core.fsmonitor` names. Git 2.54 takes hooks from its
  configuration and cannot be told to start none; the service refuses to start with it as
  `git-version-not-supported`.
- The repository's content filters stay in force, because they decide what a file holds. The service adds
  a tree without its files, reads every `filter.<name>.clean`, `.smudge` and `.process` in the settings Git
  uses in that tree, those of the machine and of the account included, and only then lets Git write the
  files. It looks again before a `finish`.
  - A `<name>` that `filters` does not list is refused as `filter-not-allowed`, whatever the value is and
    whether or not a file uses the filter.
  - The command of a listed one starts with an absolute path, for example
    `/usr/bin/git-lfs clean -- %f`; `git-lfs` writes its own settings without one. No other word of it is a
    relative path with a `/`. Any other command is `filter-not-allowed` too.
  - The service looks for both at its start as well, and does not start when it finds one.
  - A command with an absolute path into the tree is refused as `filter-in-tree`.
  - A word that is no path refuses nothing. When the command means a file by it, a commit can hold a file
    of that name.

Git and its filters run in the root of a tree, where an entry of `PATH` that is empty, `.` or another
relative path leads into the tree. The service refuses to start with one, or without `PATH`, as
`path-entry-not-absolute`.

To list a name means that its program gets whatever anybody's commit holds, and that a program which
reads settings from the tree follows the commit's: `git-lfs` reads `.lfsconfig`. List only a filter that
may do so.

A setting can hang on a condition (`includeIf`). One whose condition holds in the new tree alone is seen
by `make` too, because the tree stands when the service looks.

Git gets no setting from the environment of the service: every variable whose name starts with `GIT_` is
taken away, those that name other settings files included.

Every Git call has `git_seconds`. One that takes longer is ended with every process in its process group,
the filters it started included.

On Linux, from version 5.3, a Git call also ends with the service, however that ends: `worktree` starts
itself once more for each call, as `worktree order-git`, and this guard ends the process group when the
service is gone. It cannot reach a process that left the group, or one that stayed when Git had ended.
Run the service as a systemd unit that keeps `KillMode=control-group`, its default, and those end as well.
On another system there is no guard, and whatever starts the service has to end what it leaves.

## Durable state

The orders are a table of the registry, `typed_orders_1`, which the service makes at its first start; no
other command reads or writes it, and the registry's version does not change. A row holds the id, the
repository, the purpose, the commit, the time it was saved, and then what is known: the tree's path once
it is made, the lasting refusal, the time a `finish` was saved, and the commit the tree was finished at.
A tree made on an order is an ordinary record of the registry with the owner `typed-order` and the
order's time as its creation time; only a record with both is the order's own.

| A kill after | Leaves | The same order |
| --- | --- | --- |
| the order was saved | no record | creates the tree |
| the record was reserved | a record in `provisioning`, no tree | creates the tree |
| Git began | a tree without files or with some of them | checks the commit out again, or clears a tree Git had not begun to fill and creates it |
| Git ended | a complete tree, a record in `provisioning` | checks the commit out again and activates the record |
| the record became active | a tree without a saved answer | saves the answer |
| `finish` was saved | an active tree, perhaps with an archive | finishes; an archive that holds the tree's state is used again |
| the tree became finished | a finished record without a saved answer | saves the answer |

A tree is made when its record says so, and nothing in the tree says it instead: not that Git marks it as
locked, nor that it does not.

A Git process can outlive the service, for a moment or where no guard runs. Each one that makes a tree
therefore holds a lock on `worktree/orders/<id>.lock` in the state directory, as its standard input, for as
long as it runs. Until it ends the order is `running`, and no second Git starts for it.

An operator may clear an interrupted creation with `worktree reconcile`; the same order then creates the
tree anew, because nobody was told of the first one.

A checkout is made and completed with the `git reset --hard` that `git worktree add` runs itself. Nobody
was told the path before. A file Git does not track there stays, a change to one it tracks does not, and a
tree that somebody put on a branch or another commit meanwhile is refused as `tree-not-made`.
