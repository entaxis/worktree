# Typed orders of a program

`worktree serve` lets a program that has neither a shell nor Git ask for a managed tree, ask what
became of it, and finish it. It is off by default: nothing starts it but the command itself, and it
needs a settings file. This page is the whole protocol, `worktree.orders/1`.

## Settings

`worktree serve --settings <file>` reads a TOML file once, at the start:

```toml
version = 1
listen = "127.0.0.1:7421"
repository = "/srv/checkouts/example"
base = "refs/remotes/origin/main"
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
| `certificate`, `key` | The service's own certificate chain and its key, PEM. |
| `client_ca` | The certificates that sign the certificate of this right, PEM. |
| `client_name` | The DNS name the client's certificate has to carry. |

Every setting is required and an unknown one is refused. Once it listens, the service prints the
address, as one line or with `--json` as one JSON object. Its standard error names, for the operator,
the reason behind each refusal. One service runs for a registry; a second one is refused as
`orders-already-served`.

The service does not fetch. A commit the repository does not hold is unknown to it.

## Connection

TCP on the loopback address, TLS 1.3 only. The client presents a certificate that `client_ca` signed
for client authentication, that is valid now and that carries `client_name`. Without it the handshake
fails and no octet of an order is read or answered. Sessions are not resumed, so every connection
shows the certificate again. A handshake has 10 seconds, an open connection may be silent for 10
minutes, and 16 connections are open at once; the next one is closed.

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

The fields may come in any order. A missing, unknown or repeated field is `order-not-readable`.

### Answers

```json
{"version":1,"ok":true,"order":"make","id":"change-17","state":"made","commit":"0123456789abcdef0123456789abcdef01234567","path":"/srv/trees/example/change-17"}
{"version":1,"ok":true,"order":"finish","id":"change-17","state":"finished","commit":"0123456789abcdef0123456789abcdef01234567","head":"89abcdef0123456789abcdef0123456789abcdef","path":"/srv/trees/example/change-17"}
{"version":1,"ok":false,"order":"make","id":"change-17","refusal":"id-has-other-content"}
```

The fields come in this order and without spaces. `order` and `id` are absent where the line did not
hold readable ones. A string escapes only what JSON demands.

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
| `id-taken` | `make` | The id belongs to a tree or an order of somebody else. |
| `commit-unknown` | `make` | The repository holds no commit of exactly this id. |
| `commit-not-on-base` | `make` | The commit is not on the base branch. |
| `tree-not-made` | `make` | Git did not make the tree. The same order tries again. |
| `id-unknown` | `look`, `finish` | No order of this id was saved. |
| `tree-not-ready` | `finish` | The `make` of this id has not ended, or was refused. |
| `tree-in-use` | `finish` | A session holds a lease on the tree. |
| `tree-locked` | `finish` | Git holds a lock in the tree, or an operation is in progress. |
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
  another try takes a new id. After `tree-not-made` and `service-failed` the order stays open.
- `finish` is saved before the service acts, and its `finished` is a first answer. A refused `finish`
  leaves the tree in work and may be sent again.
- An order goes on to its end when its connection closes.
- After a kill of the service, `look` says `interrupted`, and the same order goes on from where it was.

## Finish

`finish` is `worktree finish --archive`: it refuses a live lease and a Git lock, writes an archive of
whatever no remote holds, changes and ignored files included, and marks the tree finished. It deletes
nothing. The tree is removed by `worktree gc`, which an operator applies.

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
| Git began | a tree Git still marks as locked | completes the checkout, or clears a tree without content and creates it |
| Git ended | a complete tree, a record in `provisioning` | activates the record |
| the record became active | a tree without a saved answer | saves the answer |
| `finish` was saved | an active tree, perhaps with an archive | finishes; an archive that holds the tree's state is used again |
| the tree became finished | a finished record without a saved answer | saves the answer |

A Git process can outlive a killed service. `git worktree add` therefore holds a lock on
`worktree/orders/<id>.lock` in the state directory, as its standard input, for as long as it runs. Until
it ends the order is `running`, and no second Git starts for it.

An operator may clear an interrupted creation with `worktree reconcile`; the same order then creates the
tree anew, because nobody was told of the first one.

A checkout is completed with the `git reset --hard` that `git worktree add` runs itself. Nobody was told
the path before, and a file Git does not track there stays. A `post-checkout` hook of the repository does
not run again for such a tree.
