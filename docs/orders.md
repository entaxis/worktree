# Typed orders of a program

`worktree serve` lets a program that has neither a shell nor Git ask for a managed tree, ask what
became of it, and finish it. The program can also have what changed in a tree kept as a commit, have that
commit joined with the base branch, and have the join shown as a file. It can have whole files of a commit written
into one as well. Where the settings allow it, the program can have the base branch moved to the change of a join.
The service is off by default: nothing starts it but the command itself, and it needs a settings file. It runs on
Linux from version 5.3 and refuses to start anywhere else, as `system-not-supported`. It looks at the version the
system names and at nothing else: a late one that lacks what the service needs ends the start as
`git-without-answer`. This page is the whole protocol, `orders/2`, as this service speaks it: another service can
have other orders in the same frame, and an answer names its service. The service also speaks `orders/1`, and [The
first version](#the-first-version) says what differs there.

## Settings

`worktree serve --settings <file>` reads a TOML file once, at the start:

```toml
version = 1
listen = "127.0.0.1:7421"
repository = "/srv/checkouts/example"
base = "refs/remotes/origin/main"
trees = 8
filters = []
merge_drivers = []
git_seconds = 300
tree_bytes = 2000000000
tree_path_bytes = 50000000
author_name = "Order Service"
author_email = "orders@example.com"
keep_files = 2000
keep_bytes = 20000000
commits = 500
show_file_bytes = 200000
show_bytes = 1000000
files_bytes = 400000
land = false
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
| `trees` | How many trees of orders may be unfinished at once, 1 or more. A finished tree does not count, and it stays on the disk until `worktree gc` removes it. See [Finish](#finish). |
| `filters` | The names of the content filters that may be set for the repository, `[]` for none. See [What runs on the machine](#what-runs-on-the-machine). |
| `merge_drivers` | The names of the merge drivers that may be set for the repository, `[]` for none. See [Join](#join). |
| `git_seconds` | The longest one Git call of the service may take, in seconds, 1 or more. |
| `tree_bytes` | The largest tree `finish` and `keep` take, in bytes, 1 or more. See [Finish](#finish). |
| `tree_path_bytes` | The most bytes the paths of all entries of such a tree may have together, and those in one listing of Git for any order, 1 or more. See [Finish](#finish). |
| `author_name`, `author_email` | The author and committer of every commit the service makes. Each starts and ends with a letter or a digit and holds no control character, `<` or `>`; any other is refused at the start as `author-not-allowed`. |
| `keep_files` | The most files one `keep` may change, a deleted one included, 1 or more. |
| `keep_bytes` | The most bytes the files one `keep` adds or changes may have together, 1 or more. |
| `commits` | The most commits of `keep` and `join` the service holds, 1 or more. See [Kept commits](#kept-commits). |
| `show_file_bytes` | The most bytes `show` writes for one file, 1 or more. |
| `show_bytes` | The most bytes of the whole file a `show` of a `join` writes, 1 or more. |
| `files_bytes` | The same for a `show` of files, 1 or more. It may be left out, which is 400000. See [Files of a commit](#files-of-a-commit). |
| `land` | Whether `land` may move the base branch. It may be left out, which is `false`. With `true` `base` has to be the full name of a branch of the repository, such as `refs/heads/main`; any other is refused at the start as `land-base-not-a-branch`. See [Land](#land). |
| `certificate`, `key` | The service's own certificate chain and its key, PEM. |
| `client_ca` | The certificates that sign the certificate of this right, PEM. |
| `client_name` | The DNS name the client's certificate has to carry, letter for letter; upper and lower case are the same. |

Every setting but `files_bytes` and `land` is required and an unknown one is refused. Once it listens, the service
prints the address, as one line or with `--json` as one JSON object. Its standard error names, for the operator, the
reason behind each refusal, with the names of files as they are, line feeds and control octets included. No order
and no connection waits until somebody reads that: 256 lines wait to be written, one more is dropped, and the next
line that is written comes after `worktree serve: lines dropped: <number>`. Where that line stands does not say
where lines are missing. One service runs for a registry; a second one is refused as `orders-already-served`.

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
- 16 callers are connected at once. The next one is closed when its handshake is done.
- 16 handshakes run at once, in places of their own. When one more connection is opened, the oldest
  handshake that is not done gives way: its connection is closed. A caller gets in when fewer than 16
  connections are opened while its handshake runs, and one that was closed connects again.
- 64 connections are open at once: those of callers, those with a handshake, and those the service is about
  to close. One more is closed as soon as it is accepted, and no handshake gives way to it.
- The port is open to every process of the same network namespace, whatever its account. One that opens
  connections without a pause keeps new callers out for as long as it goes on, also without a certificate, and
  their connections end without an answer. No order it sends is read. A caller that is connected stays so, and
  its orders go on. When the process stops the next caller gets in, and what it left open ends after 10
  seconds.
- When the process or the system has no free file descriptor, the service notes that on its standard error
  and accepts again a second later. The callers wait meanwhile.
- After any other lasting error of its listener the service ends with code 1, and after a panic of the thread
  that accepts with code 101. It writes the lines that wait, then the error or what the panic said, and ends
  when that is done or after 5 seconds, whether or not somebody reads. A line that comes after the end has
  begun is neither written nor counted.
- The lines that wait are lost when a signal ends the service, and when its process aborts: at a panic within a
  panic, a failed allocation or a stack overflow. An abort writes to standard error itself first, so the process
  can stay there as long as that is full and nobody reads.
- However the service ended, an order it was working on goes on when it is sent again after the next start.

## Frame

One order is one JSON object on one line that ends with a line feed (`0x0A`), in UTF-8. A line that starts
with exactly the 13 octets `{"version":2,` has at most 65536 octets with its line feed, any other at most
4096. One answer is one such line. Answers come in the order of the orders of a connection; the
service reads the next order when it has answered the one before. A longer line is answered with
`order-not-readable` and ends the connection; a caller that goes on sending may meet the end first. An
unfinished last line is no order.

### Orders

```json
{"version":2,"order":"make","id":"change-17","purpose":"dependency-refresh","commit":"0123456789abcdef0123456789abcdef01234567"}
{"version":2,"order":"look","id":"change-17"}
{"version":2,"order":"finish","id":"change-17"}
{"version":2,"order":"keep","id":"change-17-kept","tree":"change-17"}
{"version":2,"order":"join","id":"change-17-joined","tree":"change-17"}
{"version":2,"order":"show","id":"change-17-joined"}
{"version":2,"order":"show","id":"change-17-read","from":"change-17-joined","files":["src/main.rs","docs/old.md"]}
{"version":2,"order":"make","id":"change-18","purpose":"dependency-refresh","from":"change-17-kept"}
{"version":2,"order":"land","id":"change-17-landed","join":"change-17-joined","title":"Refresh the dependencies","body":"Read by two reviewers.\nChecks: run 4711."}
```

| Field | In | Form |
| --- | --- | --- |
| `version` | all | The number `2`. |
| `order` | all | `make`, `look`, `finish`, `keep`, `join`, `show` or `land`. |
| `id` | all | 1 to 64 of `a`-`z`, `0`-`9` and `-`, the first one no `-`. It is the id of a `make`, a `keep`, a `join` or a `land`: the one the order is saved under, or for `look`, `finish` and `show` the one it asks about. The id of a `make` becomes the id of the tree. With `files` it is one that none of them has, and names the file. |
| `purpose` | `make` | The same form as `id`. |
| `commit` | `make` | The commit of the base branch the tree starts at, by its full id: 40 or 64 of `0`-`9` and `a`-`f`. |
| `from` | `make` | The id of the `keep` or of the `join` the tree starts from, in place of `commit`. See [What a tree starts from](#what-a-tree-starts-from). A `make` has one of the two; with both or with none it is `order-not-readable`. |
| `from` | `show` | The id of the `make`, the `keep` or the `join` at whose commit files are read. It comes with `files` and never without. |
| `files` | `show` | 1 to 32 paths of files, none twice. Each has 1 to 1024 octets and no control character, starts with no `/`, and has no part that is empty, `.`, `..` or `.git`. |
| `tree` | `keep`, `join` | The id of the tree, which is that of its `make`. |
| `join` | `land` | The id of the `join`. |
| `title` | `land` | The first line of the commit's message: 1 to 200 octets, something else than white space among them, no control character and neither U+2028 nor U+2029. |
| `body` | `land` | What the message says below the title: 1 to 8192 octets, no control character but the line feed. It may be left out. |

The fields may come in any order. A missing, unknown or repeated field is `order-not-readable`, and so is
one that another order has or that is `null`.

### Answers

```json
{"version":2,"service":"worktree","ok":true,"order":"make","id":"change-17","state":"made","commit":"0123456789abcdef0123456789abcdef01234567","path":"/srv/trees/example/change-17"}
{"version":2,"service":"worktree","ok":true,"order":"finish","id":"change-17","state":"finished","commit":"0123456789abcdef0123456789abcdef01234567","head":"89abcdef0123456789abcdef0123456789abcdef","path":"/srv/trees/example/change-17"}
{"version":2,"service":"worktree","ok":true,"order":"look","id":"change-18","state":"interrupted","commit":"0123456789abcdef0123456789abcdef01234567"}
{"version":2,"service":"worktree","ok":false,"order":"make","id":"change-17","refusal":"id-has-other-content"}
{"version":2,"service":"worktree","ok":true,"order":"keep","id":"change-17-kept","state":"kept","tree":"change-17","base":"0123456789abcdef0123456789abcdef01234567","commit":"456789abcdef0123456789abcdef0123456789ab","ignored":2}
{"version":2,"service":"worktree","ok":true,"order":"look","id":"change-17-joined","state":"joined","tree":"change-17","kept":"456789abcdef0123456789abcdef0123456789ab","base":"0123456789abcdef0123456789abcdef01234567","commit":"cdef0123456789abcdef0123456789abcdef0123","tip":"0123456789abcdef0123456789abcdef01234567"}
{"version":2,"service":"worktree","ok":true,"order":"land","id":"change-17-landed","state":"landed","join":"change-17-joined","tree":"change-17","base":"0123456789abcdef0123456789abcdef01234567","commit":"23456789abcdef0123456789abcdef0123456789","branch":"refs/heads/main"}
{"version":2,"service":"worktree","ok":true,"order":"look","id":"change-17-joined","state":"joined","tree":"change-17","kept":"456789abcdef0123456789abcdef0123456789ab","base":"0123456789abcdef0123456789abcdef01234567","commit":"cdef0123456789abcdef0123456789abcdef0123","tip":"23456789abcdef0123456789abcdef0123456789","landed":"23456789abcdef0123456789abcdef0123456789"}
{"version":2,"service":"worktree","ok":false,"order":"land","id":"change-20-landed","refusal":"base-moved"}
{"version":2,"service":"worktree","ok":true,"order":"show","id":"change-17-read","state":"shown","commit":"cdef0123456789abcdef0123456789abcdef0123","path":"/srv/state/worktree/orders/shown/change-17-read","length":1234,"sha256":"6789abcdef0123456789abcdef0123456789abcdef0123456789abcdef012345"}
{"version":2,"service":"worktree","ok":true,"order":"look","id":"change-19-kept","state":"interrupted","decided":true,"tree":"change-19","base":"0123456789abcdef0123456789abcdef01234567"}
```

The fields come in this order and without spaces: `version`, `service`, `ok`, `order`, `id`, and then with
`ok` true `state`, `decided`, `join`, `tree`, `kept`, `base`, `commit`, `branch`, `tip`, `landed`, `ignored`,
`head`, `path`, `length` and `sha256`, as far as the state has them, or with `ok` false `refusal` alone. `version`, `ignored` and
`length` are integers, `ok` and `decided` are booleans, the others are strings. `service` is always
`worktree`; an order does not carry it. `order` and `id` are absent where the line did not hold readable ones.
A string escapes only what JSON demands.

| Field | Of a `keep` | Of a `join` | Of a `land` |
| --- | --- | --- | --- |
| `decided` | With `interrupted`: whether its commit is made and saved. | The same. | The same. |
| `join` | | | The id of the `join`. |
| `tree` | The id of the tree. | The id of the tree. | The id of the tree of the `join`. |
| `kept` | | The kept commit it took. | |
| `base` | The parent of the commit. | The commit of the base branch it was built on, and the parent of the result. | The parent of the commit, which is that of the `join`. |
| `commit` | The kept commit. | The result; absent with `conflict`. | With `landed`: the commit with which the base branch holds the change. |
| `branch` | | | With `landed`: the full name of the base branch. |
| `tip` | | With `look`: the commit the base branch is at now. The result still fits when it equals `base`. | |
| `landed` | | With `look`: the commit with which the base branch holds its change now: one a `land` made, or the `commit` of the `join`. Absent when it holds neither. | |
| `ignored` | How many ignored files stayed out of the commit. | | |
| `path`, `length`, `sha256` | | With `show`: the file, its length in octets and its SHA-256. | |

`landed` says what the branch holds, whoever brought it there: a `land`, or a person who moved the branch to the
commit of the `join`. The branch holds a commit when it is there or went on after it. One that went back holds it no
more, and `look` has no `landed` then. The answer to the `land` itself stays its first one. A change that came to the
branch in any other commit, for example squashed or rebased, is not seen.

A `show` of files has `commit`, the one that was read, and `path`, `length` and `sha256` as with a `join`.

A `look` at a tree has `landed` too: the same of a `join` of this tree, and of several that landed the one that ended
last.

| `state` | Answers | Meaning |
| --- | --- | --- |
| `made` | `make`, `look` | The tree stands at `path`, detached at `commit`. |
| `kept` | `keep`, `look` | What changed in the tree is the commit `commit`. |
| `joined` | `join`, `look` | The kept commit and the base are the one commit `commit`. |
| `conflict` | `join`, `look` | The two change the same place. A `make` with `from` gets a tree that holds the marks. |
| `shown` | `show` | The file at `path` holds what the join changes, or the files the order names. |
| `landed` | `land`, `look` | The base branch `branch` holds the change of the `join` with `commit`. Where the order moved it, it moved from `base`, and the files of the primary checkout with it where that has the branch checked out. |
| `running` | all | An order for this id is being carried out. Look again. |
| `interrupted` | `look` | The last order was saved and did not end, and nothing works on it. Send it again; it goes on. `decided` says from where a `keep`, a `join` or a `land` does. |
| `finished` | `finish`, `look` | The tree is finished. `head` is the commit it stood at. |
| `removed` | `look` | The tree was finished or retired and is gone. |

| `refusal` | Answers | Meaning |
| --- | --- | --- |
| `order-not-readable` | all | The line is not an order. |
| `version-not-supported` | all | `version` is a number other than `1` and `2`. The answer is one of `orders/1`. |
| `order-unknown` | all | `order` names none of the seven. |
| `id-not-allowed`, `purpose-not-allowed`, `commit-not-allowed` | all | The field is not of its form. `id-not-allowed` stands for `from`, `tree` and `join` too. |
| `title-not-allowed`, `body-not-allowed` | `land` | The field is not of its form. |
| `files-not-allowed` | `show` | The list or a path in it is not of its form. |
| `id-has-other-content` | `make`, `keep`, `join`, `land`, `show` | The id was used for another order, or for the same one with another purpose, start, tree, `join` or text. For a `show` of files: the id is that of a saved order. |
| `id-taken` | `make`, `keep`, `join`, `land` | The id belongs to a tree of somebody else, or to an order for another repository. |
| `start-unknown` | `make`, `show` | `from` is the id of no ended `keep` and of no ended `join`, and for `show` of no ended `make` either. |
| `commit-unknown` | `make`, `show` | The repository holds no commit of exactly this id. |
| `commit-not-on-base` | `make` | The commit is not on the base branch. |
| `too-many-trees` | `make` | As many trees are not finished as `trees` allows. The same order tries again. |
| `filter-not-allowed` | all but `look` and a `show` of files | A content filter is set that `filters` does not list, or not with a command of the form below. |
| `filter-in-tree` | `make`, `finish`, `keep`, `land` | The command of a listed content filter names a path in the tree, for `land` in the primary checkout. |
| `time-limit` | all | A Git call took longer than `git_seconds` and was ended. The same order goes on. |
| `tree-not-made` | `make` | Git did not make the tree. The same order tries again. |
| `id-unknown` | `look`, `finish`, `show` | No order of this id was saved; for `finish` no `make`, for `show` no `join`. |
| `tree-unknown` | `keep`, `join` | No `make` of the id in `tree` was saved. |
| `tree-not-ready` | `finish`, `keep` | The `make` of this id has not ended, or was refused. |
| `tree-in-use` | `finish`, `keep` | A session holds a lease on the tree, or for `keep` another order works on it. |
| `tree-locked` | `finish` | Git holds a lock in the tree, or an operation is in progress. |
| `tree-too-large` | `finish`, `keep` | The files of the tree are larger together than `tree_bytes`, or the packed refs of its submodules are, or a line of those is longer than 65536 octets. |
| `tree-paths-too-large` | all but `look` | The paths of the tree's entries, or those in one listing of Git for the order, are longer together than `tree_path_bytes`. The same order tries again. |
| `tree-too-deep` | `finish`, `keep` | The directories of the tree go deeper than Git can look. |
| `file-not-regular` | `finish`, `keep` | A file of the tree that Git reads by its name is a link, a pipe or something else, or `keep` found a pipe, a socket or a device. |
| `worktreekeep-too-large` | `finish` | The `.worktreekeep` files of the tree hold more than 65536 bytes together, or the patterns of the nested ones have more. |
| `submodules-too-deep` | `finish` | The tree holds submodules nested deeper than 16. |
| `archives-set-aside` | `finish` | Three archives of the tree are set aside, and an operator has to clear them. See [Finish](#finish). |
| `tree-not-finished` | `finish` | The tree could not be proven recoverable. Nothing of it was removed. |
| `tree-gone` | `finish`, `keep` | The tree was retired without an order. |
| `tree-finished` | `keep` | The tree is finished. |
| `link-in-tree` | `keep`, `land` | The tree holds a symbolic link that Git does not ignore; for `land` the change writes one. |
| `repository-in-tree` | `keep`, `land` | The tree holds a repository or records a submodule, and Git does not ignore it; for `land` the change touches one. |
| `nothing-to-keep` | `keep` | The tree holds what the parent of its commits holds. |
| `keep-too-many-files` | `keep` | More files changed than `keep_files` allows. |
| `keep-too-large` | `keep` | The changed files are larger together than `keep_bytes`. |
| `nothing-kept` | `join` | No `keep` of the tree has ended. |
| `merge-driver-not-allowed` | `join` | A merge driver is set that `merge_drivers` does not list, or not with a command of the form below. |
| `too-many-commits` | `keep`, `join` | The service holds as many commits as `commits` allows. The same order tries again. |
| `commit-not-made` | `keep`, `join`, `land` | Git did not make the commit, or did not hold it. The same order tries again; [Kept commits](#kept-commits) says what no further try changes. |
| `ref-locked` | `keep`, `join`, `land` | The commit is made, and the file `refs/worktree-orders/<id>.lock` in the Git directory of the repository keeps its ref from being written, or for `land` the one beside the base branch. The same order tries again. See [Kept commits](#kept-commits). |
| `join-not-ready` | `show`, `land` | The `join` has not ended. |
| `join-in-conflict` | `show`, `land` | The `join` ended in a conflict, which is no candidate. |
| `show-file-too-large` | `show` | What changed in one file is longer than `show_file_bytes`. |
| `show-too-large` | `show` | The file is longer than `show_bytes`, or the head of the one with files longer than `files_bytes`. |
| `join-not-shown` | `show` | The file could not be written, or it would not be the one of the first answer. |
| `land-not-allowed` | `land` | The settings do not say `land = true`. |
| `join-unknown` | `land` | No `join` of the id in `join` was saved. |
| `base-moved` | `land` | The base branch is not at the commit the `join` was built on, and does not hold its change. A `join` with a new id is built on where it is now. |
| `base-in-other-tree` | `land` | A linked tree has the base branch checked out, or rebases it. |
| `checkout-locked` | `land` | Git holds a lock on the index or on `HEAD` of the primary checkout, or an operation is in progress there, or another `land` works there. |
| `checkout-elsewhere` | `land` | The primary checkout has the base branch checked out, and its setting `core.worktree` leads its files to another place. |
| `file-in-the-way` | `land` | Where the change is to be written, the primary checkout holds a change of somebody, staged or not, or a file no commit has, ignored or not. |
| `base-not-moved` | `land` | Git did not write the files or did not move the branch. The same order tries again. |
| `service-failed` | all | The service could not read or write its state, Git ended without an answer, or Git could not read the repository when it looked for a commit. The same order goes on. |

Both lists are closed. A refusal carries no text besides its name.

## What a tree starts from

With `commit` a tree starts at a commit of the base branch. With `from` it starts at what an ended order left, on
the base branch or not:

| `from` is the id of | The tree starts at | The parent of what is kept from it |
| --- | --- | --- |
| a `keep` | the kept commit | the kept commit |
| a `join` that ended as `joined` | the commit of the `join` | the commit of the `join` |
| a `join` that ended in a `conflict` | the files with the marks | the `base` of the `join` |

- A tree that starts from a `joined` one holds exactly what a `land` of that `join` would bring to the base
  branch, so a program can check it there first. `look`, `finish` and `keep` work in it as in any other. A `join` of
  what was kept from it has the change of both.
- The tree keeps its start when the base branch moves, and when the `join` lands.
- The ref of the order in `from` holds the commit, and the service deletes no such ref. See [Kept
  commits](#kept-commits).
- An order that has not ended, and the id of a `make` or a `land`, is `start-unknown`.

## What a repeated order does

- The id is the key of an order. `make` is saved before the service acts on it, with its purpose, its
  commit and the repository. With `from` the commit is the one that order left, and stays it.
- `keep` and `join` are saved before the service acts too: with the tree, the time and the parent of the
  commit, and a `join` with the kept commit it takes. A `make`, a `keep` and a `join` never share an id.
- Their first answers are `kept`, `joined` and `conflict`. After a refusal the order stays open, `look` says
  `interrupted`, and the same order tries again. `start-unknown`, `tree-unknown` and `nothing-kept` come
  before anything is saved, and leave the id free. So does every refusal of a new `land` for what the service
  finds when it looks: it leaves no saved order and no commit, and `look` says `id-unknown`.
- `land` is saved once nothing refuses it and before the service acts, with the `join`, the title, the body, the
  time, the base branch and the two commits it takes from the `join`. Its id is one nobody used, like that of every
  order. Its first answer is `landed`.
- A saved `land` that is refused stays open like any other saved order. Saved or not, a refused `land` moves the
  branch later when it is sent again and nothing stands against it any more. After `base-moved` that happens when
  the branch is at `base` again, so a caller that joins anew does not send the old one again.
- A refusal is not the end of a saved order, and it has changed no branch and no file of the primary checkout;
  [Land](#land) names the one case in which files still have to go back. A refused `make` can leave a tree
  that is half made, and a refused `finish` an archive, with the one before it set aside; the same order goes
  on from there. `look` says `made` after a refused `finish`. Where the service could not write that the
  `finish` was refused, the answer is `service-failed` and `look` says `interrupted`.
- A refused `keep`, `join` or `show` has changed no file of a tree either. After `time-limit`,
  `service-failed`, `commit-not-made` and `ref-locked` the repository can hold objects that no ref holds.
- An `interrupted` answer for a `keep`, a `join` or a `land` has `decided`. With `true` the commit of the order is made
  and saved, and the same order ends with that commit, whatever the tree holds by now. With `false` a `keep`
  that is sent again reads the tree as it is then, and a `join` joins the same two commits again, so its
  caller has nothing to choose. Nor has that of a `land`, whose commit is the same in both cases. The answer
  names no commit in either case. A `look` that is sent while the same
  order is on its way can say `false`.
- A caller that sends a refused or unanswered `keep` again and may have changed the tree since asks `look`
  first. With `decided` `true` it sends a new id when it wants the tree as it is now. A saved commit that is
  gone from the repository is made again from the files as they are, so `decided` does not promise the older
  files.
- `show` saves its first answer with the `join` and is no order of its own. A `show` of files saves nothing.
- The same `make` gets the first answer again, octet for octet, whatever became of the tree since. It
  gets `running` while the first one is being carried out.
- The answers `made`, `finished`, `kept`, `joined`, `conflict`, `shown` and `landed` are kept, and no refusal is. After
  a refusal of a `make` that was saved, `commit-unknown`, `commit-not-on-base` and `id-taken` included, the
  order stays open, `look` says `interrupted`, and the same order tries again.
- An id that was saved for another repository is not saved again: every `make` and `land` with it is `id-taken`, and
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
`worktree gc`, which an operator applies. A finished tree does not count among the `trees` and stays on the disk
until the operator removes it, so an operator runs `worktree gc` from time to time.

It is `worktree finish --archive` with two differences:

- It asks no remote. A commit is held when a ref of the primary checkout holds it, a branch as well as
  what the last fetch saw of a remote. Every other commit goes into the archive, whose manifest says
  `remotes_asked` false. `worktree gc` asks the remotes: a tree whose commit a local branch alone holds is
  finished without an archive, and `gc` keeps it until a remote holds the commit or somebody archives it.
- It looks at the whole tree first and opens no file for it. It refuses
  - `tree-too-large`: the lengths of all files and links together are more than `tree_bytes`. Ignored files
    and build output count, although an archive leaves build output out.
  - `tree-paths-too-large`: the paths of all entries, directories and empty files included and each from the
    root of the tree, have more bytes together than `tree_path_bytes`. The service holds the paths of a tree
    in memory, which takes a multiple of these bytes, the more so the shorter they are. It looks into no
    further directory after that. Every later look of the same order at the tree, by Git or by the service, has
    the same bound, so entries that are added meanwhile are counted too.
  - `tree-too-deep`: Git holds one file descriptor for each level of directories. The levels and 64 more
    have to fit into the limit of the process (`ulimit -n`), and the path of each directory into 4095
    octets. A directory beyond that is not opened.
  - `file-not-regular`: the `.git` of the tree, or a `.gitignore`, `.gitattributes`, `.gitmodules` or
    `.worktreekeep` anywhere in it, is no regular file.

An archive of the tree that does not hold its state any more is set aside as `<id>.superseded-<time>` when
another is written. The service deletes none. A `finish` that finds three of them for its tree is refused as
`archives-set-aside`, whether or not it would write another, until an operator has cleared them. `worktree
prune-archives` deletes no archive of a tree that still stands, so it takes moving them out of
`worktree/archives/<repository>/` in the state directory, or deleting what nobody needs.

The `.worktreekeep` files of a tree say which build output its archive holds all the same. The service reads
65536 bytes of them together, and refuses a tree in which they hold more as `worktreekeep-too-large`. For Git
each line of one below the root is a pattern with the path of its directory before it. These patterns have the
same bound together, and the same refusal. What counts of a pattern is all of it: the path with a slash before
and after it and a `\` before each `\`, `*`, `?` and `[` in it, `**/` where the line has no slash of its own,
and the line.

The bound is a constant and no setting. The files a repository commits can go above it by themselves, with many
lines in deep directories, and then every `finish` of a tree with them is refused. An operator finishes such a
tree with `worktree finish --archive`, which has no such bound; the same order then answers `finished`. Fewer
lines in those files bring later trees below the bound.

The file at the root goes to Git as the service read it, in a file with mode 600 below
`worktree/orders/keep-files/` in the state directory, which is gone when Git has listed what it keeps. So the
lines the service read decide, whatever the file in the tree holds by then. Where the service cannot write that
file, the caller gets `tree-not-finished` and the operator reads `keep-file-not-copied` with the reason.

None of these refusals is saved. The same `finish` tries again.

The search for lock files has no bound. It goes through the Git directory of the tree, and through `refs`,
`logs/refs` and `reftable` in that of the repository.

Each submodule with files costs two Git calls, and `git_seconds` is for one call: a `finish` as a whole has no
limit. The service opens the directory of a submodule without following a link and gives Git the open
descriptor by its name below `/proc`. Git reads the path of the directory from it and goes on with that path.

Where the branch of a submodule stands may be in its `packed-refs`, which the service reads itself, also when
the `.git` file of the submodule leads out of the tree. A line of it has at most 65536 octets with its line
end. One look at the tree reads files with at most `tree_bytes` together; each counts whole, and what it grows
by meanwhile too. Above either the order is refused as `tree-too-large`.

Whoever writes in a tree can make its `finish` refuse for good, for example with a named pipe or with
more than `tree_bytes`. Such a tree is not finished and keeps its place among the `trees` until a person clears it.

## Keep

`keep` makes one commit of everything in a tree that Git does not ignore, whoever changed it and whether or
not it is in the index of the tree. The tree is only read: its files, its index, its `HEAD` and its branches
stay as they are, also after a refusal.

- Every `keep` of a tree makes a whole commit with the same parent, not one on top of the last: the commit
  the tree started at. In a tree that started from a conflict it is the base of that `join`, so no commit
  with marks is in the history of a kept one.
- Author and committer come from the settings, the time is the one the order was saved at, and the message
  holds the purpose of the tree, the id of the order and the id of the tree. A commit is not signed, whatever
  the settings of Git ask for. The same files therefore get the same commit id after a kill.
- The files are copied into a directory of the service first, each opened below the root of the tree without
  following a link. A listed content filter gets the copy. A hard link is a regular file, and its content is
  kept. The copying has no time limit: a file system that does not answer holds the order, its connection and
  the tree until it does.
- The `.gitattributes` and `.gitignore` in the tree itself decide how Git stores line ends and encodings, and
  what a `keep` holds.
- A file is ignored when Git ignores it there and the commit the tree started at does not hold it. `ignored`
  counts those files one by one, also in a directory that is ignored as a whole; an ignored link counts, and
  what it leads to does not.
- `link-in-tree` and `repository-in-tree` also stand for a link or a submodule that the base already holds:
  such a repository keeps no change through this service.
- `keep_files` and `keep_bytes` count what differs from the parent of the commit. Git stores the files in the
  directory of the service first, and they go into the repository when both hold and no lease came meanwhile.
  A `keep` that is refused before that leaves nothing there. An end of the service or of Git between that and
  the ref leaves objects no ref holds, which `git gc` clears as it does any others.
- While it runs, a `keep` takes up to about twice `tree_bytes` in the state directory: the files, and what
  Git stores of them.
- Marks of a conflict that are left in a file are kept as any other line.

A live lease refuses, before the files are read and once more after that. Nothing stops a process without a
lease from writing meanwhile. A lock of Git in the tree does not refuse: `keep` does not use what it locks.

## Join

`join` takes the last kept commit of a tree and the commit the base branch is at, and makes one commit of
both whose only parent is that commit of the base. It writes no file of a tree and no branch. The last kept
commit is the one whose `keep` ended last: an interrupted `keep` that is sent again and ends after a later one
is the last, also with the commit it had saved before. When the base branch moves, `look` shows another `tip`,
and a `join` with a new id is built on it.

- Author and committer come from the settings, the time is the one the `join` was saved at, and the message
  holds the purpose of the tree, the id of the order and the id of the kept commit.
- `join` looks at no tree. It works as well when the tree is finished or gone.
- With `conflict` the service keeps the files with the marks. A `make` with the id of that `join` in `from`
  gets a tree with them, a `keep` in that tree has the base as its parent, and the next `join` goes on from
  there. A conflict without marks, for example a file that one side deleted, has no trace in the files.
- The attributes of files (`.gitattributes`) come from the commit of the base branch the join is built on,
  for `join` and `show`. What a kept commit changes in them counts from the next join on, once it is on
  the base branch. Those of the machine and of the repository itself (`info/attributes`) stay in force.
- `merge.renormalize` is false, and a conflict has two sides, whatever the settings say.
- A merge driver is refused as `merge-driver-not-allowed` unless `merge_drivers` lists its name: each
  `merge.<name>.driver`, whether or not a file uses it, and the value of `merge.default`, also when it names a
  driver of Git's own. The command of a listed one has the form of a filter's command. The service looks at
  its start and at each `join`.
- A listed merge driver runs in the primary checkout, where Git puts its temporary files. Its command is not
  held against the paths of a tree. One that fails makes a `conflict`, which is the first answer of the `join`
  like any other.
- `join` and `show` need Git 2.41 or later, and the service does not look at that: with an older one every try
  of a `join` is `commit-not-made`, and of a `show` `join-not-shown`.
- In a partial clone a `join` that needs content which was left out is `commit-not-made` on every try, until
  somebody gets that content.

## Show

`show` writes what a `join` changes into one file and answers with its path, its length and its SHA-256. The
file is outside every tree, `worktree/orders/shown/<id>` in the state directory, with mode 600. It is UTF-8.
The same `show` gives the same octets: a file that is gone or that somebody changed is written again, and one
that Git would write in other octets by now is refused as `join-not-shown`. It has three parts:

```text
worktree-join/1
join change-17-joined
base 0123456789abcdef0123456789abcdef01234567
commit cdef0123456789abcdef0123456789abcdef0123
files 2
text M 100644 100644 src/main.rs
not-shown A 000000 100644 images/logo.png

diff --git a/src/main.rs b/src/main.rs
...
```

- The head, up to `files` with their number.
- One line for each changed file: `text` or `not-shown`, Git's letter for the change (`A`, `D`, `M`, `T`),
  the mode before, the mode after, and the path as Git quotes it. Of a `not-shown` file the patch has the
  header and Git's line `Binary files … differ`, and not the change: Git takes its content for binary, the
  attributes of the base say so, or its part of the patch would be no UTF-8.
- An empty line and Git's patch, without renames, with whole object ids and three lines of context.
  Neither a program for differences nor one that turns a file into text runs. A driver that the settings of the
  checkout define (`diff.<driver>.xfuncname`) can change the text behind `@@`.

`show_file_bytes` counts one file's part of the patch, `show_bytes` the whole file. Above one of them there is
no file. The service writes a temporary one beside it first, which goes with the order; one that a kill leaves
stays in `shown`. The service deletes no shown file either.

### Files of a commit

With `from` and `files` a `show` writes whole files as they are in one commit into one file, and answers with that
commit. So the order reads any file of the repository the service serves, at the commits its orders left, and not
only what a `join` changes. Every caller the service accepts can send it.

The commit is the one the order in `from` left: of a `make` the one its tree started at, of a `keep` and a `join`
the one it made, of a `join` in conflict the one with the marks. The tree does not count: what was changed in it
since is not read, and it may be finished or gone. The id of a `land`, and an order that has not ended, is
`start-unknown`.

The file is `worktree/orders/shown/<id>` in the state directory, with mode 600, put in place whole. It is UTF-8:

```text
worktree-files/1
files change-17-read
commit cdef0123456789abcdef0123456789abcdef0123
count 2
text 3 src/main.rs
gone 0 docs/old.md

fn main() {
    println!("changed");
}
```

- The head, up to `count` with the number of paths.
- One line for each path, in the order of `files`: a word, a number, and the path as the order has it.
- An empty line, and then the contents of the `text` files in the same order, each with one more line feed at its end.
  The number is how many lines that takes, which is the line feeds of the content and one. In the example the file
  ends without a line feed, so it has two of them and three lines.

| Word | Meaning |
| --- | --- |
| `text` | The whole content, as Git stores it: no filter runs, and no line end or encoding changes. |
| `gone` | The commit has no regular file of this name. A link, a directory and a submodule are none. |
| `not-text` | The content is no UTF-8, or holds a zero octet. |
| `too-large` | The content is longer than `show_file_bytes`, or it does not fit into `files_bytes` any more. |

- None of the words refuses the order. The number of the last three is 0.
- `files_bytes` counts the whole file with its head. The paths are looked at in their order: one that does not fit is
  `too-large`, and the next one is tried. Where not even the head fits, with `too-large` for each file the commit
  has, the order is `show-too-large`.
- A path is compared with the names in the commit octet for octet, upper and lower case included. It is no pattern,
  and no link is followed, neither to a file nor on the way to one. No path of the order reaches Git or the file
  system.
- The order is not saved, so `look` does not know it, and its id stays free for another one. The same order reads
  the same commit again and writes the same octets, as long as the two settings stay what they are. Another list
  under the same id takes the place of the file.
- The service deletes no such file.

## Land

`land` brings the change of a `join` to the base branch. The service checks nothing of what the change does:
whoever sends the order had that checked and read before. The order is refused as `land-not-allowed` unless the
settings say `land = true`, and then nothing of the repository is looked at, but for what a killed `land` of the
same id left: that goes back first. The service knows one right alone. An operator who sets `land = true` gives it
to every program that holds the certificate of the service.

It makes a new commit with the files and the only parent of the join's commit. The commit of the `join` stays
what it was, held by its ref. A new one is made because its text can name who read the change, which nobody
knows before the `join` has ended.

- The message is the title, and with a body an empty line and the body, each as the order has them. Git reads it
  as it is: it drops no line that starts with `#` and adds none.
- Author and committer come from the settings, the time is the one the order was saved at. A commit is not
  signed. The same order therefore ends with the same commit id after a kill.
- The branch moves from the join's `base` to the commit and from nowhere else, compared at the moment of the
  move. Where it stands elsewhere the order is `base-moved` and changes nothing. No other branch moves, nothing
  is forced, and no remote is asked or gets anything.
- Where the branch holds the change already, by another `land` of the same `join` or because somebody moved it to
  the commit of the `join`, the order is `landed` with that commit, as `look` names it. It makes no commit, moves
  nothing and looks at no file. The branch can have gone on since.
- The branch is `base` of the settings as it was when the order was saved. With another one in the settings by
  now the order is `base-moved`.
- `land` looks at no tree. It works as well when the tree of the `join` is finished, gone or on lease.
- No session holds a lease on the primary checkout: `worktree` gives leases on managed trees alone. So no lease
  stops a `land`. What a person works on there is seen by its changes and by Git's locks.

What happens to files depends on where the branch is checked out:

- Nowhere: the branch moves alone. The locks of the primary checkout count there too.
- In a linked tree, or in one that rebases it: `base-in-other-tree`.
- In the primary checkout: its files and its index move with the branch, as with
  `git merge --ff-only --no-overwrite-ignore`. The service looks first and refuses as `file-in-the-way`
  - a file of the change that differs from the old commit in the checkout or in the index, one that is missing
    or left out by a sparse checkout, and one marked with `assume-unchanged` or `skip-worktree`,
  - anything that stands where the change adds a file, also a file that Git ignores, a link in the place of a
    directory, and a directory with a file in it that is not of the change. An empty directory is in nobody's way.

  Every other file stays as it is, changed or not.

  Where `core.worktree` of the repository leads the files to another place, the order is `checkout-elsewhere`.

`land` writes regular files alone: a change that writes a symbolic link is `link-in-tree`, one that touches a
submodule `repository-in-tree`. Nothing is written through a link, so nothing leaves the checkout. Content filters
are looked at as for a `make`, and one with a command in the primary checkout is `filter-in-tree`. No hook runs,
`post-merge`, `post-checkout` and `reference-transaction` included. The attributes come from the new commit.

### While it runs

The files come first, then the index, then the branch, and each only when the one before is done. When one of them
fails the service takes the files back, and the order is refused with the branch and the files as they were.
The way back starts no filter and needs neither a setting nor a commit: before the first file is written, the index
as it was, the old files of the change and the new ones stand in the directory `worktree-land` beside the index.
The service takes back what it wrote and nothing else, and knows that by the content: a file of the change that
holds what the new commit has there, or the beginning of it. A file that somebody changed meanwhile stays as it is, and the order
is `file-in-the-way`. A file in the place of an old one of the commit is then left there, and `git status` shows
it as a change.

Meanwhile the service holds Git's lock on the index of the primary checkout, the file `index.lock` in the Git
directory of the repository. A `git commit`, `git add` or `git merge` of a person ends then with
`Unable to create '…/index.lock': File exists`. The file says whose it is:

```text
worktree land change-17-landed
files are being written
index 9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08
```

The second and the third line stand there while files may be on their way. The third one is the SHA-256 of the index
as it was. A program that writes in the checkout without Git is
not kept away. One that writes a file in the short time between the look and the write can meet Git there: Git
looks once more at a file it knows, and at one that is new to it unless it is ignored.

The service looks at everything that can refuse the order before it takes the lock, and once more under it. So an
order that is refused locks nothing, however often it is sent, unless something changed between the two looks.

Git takes no lock on the index for `git switch -c <new>`, `git checkout -b <new>` and `git branch -m`, so a person can
leave the base branch while the files are written. The service looks at what is checked out right before the branch
moves and right after:

- The person has a new branch: the files and the index go back to the old commit, where that branch is. The base
  branch moves alone, and the order is `landed`.
- A linked tree has the base branch by then: the files go back, and the order is `base-in-other-tree`.
- The base branch has another name by then: the files go back, and the order is `base-moved`.

What a person starts between that look and the move is not seen. A linked tree that takes the base branch then, or a
new branch that is made then, keeps files of another commit than its own, and `git status` there lists the change.
`git restore --staged --worktree .` brings the files to the branch, and with them whatever else is changed there.

After a kill the same order goes on: it knows its own lock, takes back what the first try wrote, and starts
again with the same commit, or finds the branch moved and only takes the lock away. The files go back before
anything refuses the order, `land-not-allowed` included, so all is then as it was before the first try. Where taking
files back fails, for example on a full disk, or the kept index is not the one the lock names, the order is
`service-failed`, the lock stays and the same order tries again. The standard error of the service says why, also
when a lock could not be taken away.

### When the service does not come back

A service that was killed during a `land` and is not started again leaves the primary checkout in one of these
states. `git log` never shows half a change, because the branch moves last.

| The branch is at | A person sees | Meaning |
| --- | --- | --- |
| the old commit | `index.lock` with one line | No file was changed. |
| the old commit | `index.lock` with three lines; `git status` may list files of the change as modified, deleted or untracked, or list all of them as staged | The files are on their way to the new commit. |
| the new commit | `index.lock`, and nothing of the change in `git status` | All is done but the lock. |
| the new commit | `index.lock` with three lines, and the primary checkout on a new branch at the old commit | The branch has moved. The files of the checkout are on their way back. |

Until the lock is gone, Git refuses every command that writes the index. The best repair is the service itself:
start it and send the same order again. `look` with its id says `interrupted` until then.

By hand, with no service and no Git process at work in the repository:

1. Read `index.lock`. When its first line does not name a `land`, it is not of this service.
2. When the checkout is on the base branch and that is at the new commit, or when the file has one line, delete
   `index.lock` and whatever beside it has a name that starts with `worktree-land`. It is done.
3. Otherwise the files go back. When `worktree-land/before` is there and `sha256sum` says the third line of the lock
   of it, move it to the place of the file `index`: what somebody had staged is in it. Then delete the same as in
   step 2, and look at `git status`. `git show --stat <commit>` with the commit of the `join` names the files of the
   change. The service began only when these files were as in the old commit, so
   `git restore --source=HEAD --staged --worktree -- <file>` brings such a file back, and a new one is deleted.
   Every other file is somebody's.

The same order may be sent after that as well: it finds a checkout like any other.

A Git process that is killed while it moves the branch can leave the file `<branch>.lock` beside the branch or
`HEAD.lock` in the Git directory. The service deletes neither, because they do not say whose they are. The order is
`ref-locked` or `checkout-locked` as long as one stands, with its path in the standard error of the service. A
person makes sure that no Git process works in the repository and deletes the file.

A kill of the service is covered, a loss of power is not: the commit, the index and the branch are written through to
the disk, the files of the checkout are not.

## Kept commits

The commit of each ended `keep` and `join` is held by a ref of the service in the repository,
`refs/worktree-orders/<id>`, so that `git gc` does not take it. No order names a ref, and no answer does.

- For `finish` and the archive they are refs of the primary checkout like any other. A tree that stands
  unchanged at a kept commit is finished without an archive. `worktree gc` asks the remotes, so it keeps such a
  tree until a remote holds the commit or somebody archives it. What was changed in the tree is archived as
  ever, whether or not a `keep` holds it.
- Whoever deletes a ref takes the commit with the next `git gc`: the answers still name it, and a finished
  tree has no archive of it. Delete one once its commit is somewhere else or not needed any more.
- Git makes the file `refs/worktree-orders/<id>.lock` in the Git directory while it writes the ref. A Git
  process that is killed meanwhile leaves it, and the order is `ref-locked` as long as it stands. It does not
  say whose it is, so the service deletes none. Its standard error names the path. A person makes sure that no
  Git process works in the repository and deletes the file; the same order then ends with the commit it made.
  This file belongs to the format `files` of the refs. With `reftable` Git locks all refs together, and the
  order is `commit-not-made` meanwhile.
- No further try changes a ref of the id that holds another commit or leads to another ref, a ref below that
  name, whatever it holds, or a file in the tree whose name Git does not take, such as `.GIT`. A person deletes
  such a ref, or renames the file.
- `commits` counts every ref below `refs/worktree-orders/`, conflicts included and whoever made it, and the
  `keep` and `join` being carried out. The service deletes none. An operator makes a place with
  `git update-ref -d refs/worktree-orders/<id>`.
- The commit of a `land` gets no such ref and does not count: the base branch holds it. The service makes it only
  when nothing refuses the order, and between the commit and the move nothing holds it. A `git gc` that takes it then
  costs nothing, because the same order makes the same commit again.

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
  - Where Git LFS is installed, for every account of the machine or for that of the service, the service
    starts once `filters` lists `lfs` and `filter.lfs.clean`, `.smudge` and `.process` each begin with the
    absolute path of `git-lfs`.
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

A Git call also ends with the service, however that ends: `worktree` starts itself once more for each call,
as `worktree order-git`, and this guard ends the process group when the service is gone. It cannot reach a
process that left the group, or one that stayed when Git had ended. Run the service as a systemd unit that
keeps `KillMode=control-group`, its default, and those end as well.

The guard says over a pipe of its own that Git ended, and only then its exit code is Git's. A call without
that word, and one that a signal ended, says nothing about what the service asked: the order is refused as
`service-failed`, no refusal is saved, and the same order goes on. The service does not start after such a
call either (`git-without-answer`). The same holds for a call that looks for a commit and ends with any
status but the one with which Git says that the commit is not there.

## Durable state

The orders are three tables of the registry, `typed_orders_1`, `typed_steps_1` and `typed_landings_1`, which the
service makes at its start where one is missing; no other command reads or writes them, and the registry's version does
not change. A row of the first is a `make`. It holds the id, the repository, the purpose, the commit, the id
in `from`, the parent of what is kept from the tree, the time it was saved, and then what is known: the tree's
path once it is made, the time a `finish` was saved, and the commit the tree was finished at. A row of the
second is a `keep` or a `join` with the tree, the purpose, the time, the parent, the kept commit it takes, and
then the commit it made, that this ended it, and the file that shows it. A row of the third is a `land` with
the `join`, its tree, the title, the body, the branch, the time, the parent, the commit whose files it takes,
and then the commit it made and that the branch holds it. A tree made on an order is an ordinary record of the
registry with the owner `typed-order` and the order's time as its creation time; only a record with both is
the order's own.

| A kill after | Leaves | The same order |
| --- | --- | --- |
| the order was saved | no record | creates the tree |
| the record was reserved | a record in `provisioning`, no tree | creates the tree |
| Git began | a tree without files or with some of them | checks the commit out again, or clears a tree Git had not begun to fill and creates it |
| Git ended | a complete tree, a record in `provisioning` | checks the commit out again and activates the record |
| the record became active | a tree without a saved answer | saves the answer |
| `finish` was saved | an active tree, perhaps with an archive | finishes; an archive that holds the tree's state is used again |
| the tree became finished | a finished record without a saved answer | saves the answer |
| `keep` or `join` was saved | perhaps a copy of the files, and objects in the repository that no ref holds | makes the commit; of the same files it is the same one |
| the commit was saved | a commit no ref holds, perhaps with a lock on its ref | holds it once no lock is left, or makes it again when it is gone |
| a ref holds the commit | a commit without a saved answer | saves the answer |
| `show` wrote its file | a file without a saved answer | writes the same file and saves the answer |
| `land` was saved | perhaps a commit no ref holds | makes the commit, which is the same one |
| the commit of a `land` was saved | perhaps `index.lock`, no file changed | makes it again if it is gone, and moves files and branch |
| `land` began with the files | `index.lock` with its three lines, some or all files and perhaps the index of the new commit | takes them back, looks again, and moves files and branch |
| `land` moved the branch | branch, index and files at the new commit, perhaps `index.lock` | takes the lock away and saves the answer |

What a killed `keep`, `finish` or `land` left in `worktree/orders/keeping/`, `worktree/orders/keep-files/` and
`worktree/orders/looks/` is deleted at the next start of the service.

A tree is made when its record says so, and nothing in the tree says it instead: not that Git marks it as
locked, nor that it does not.

A Git process can outlive the service for a moment. Each one that makes a tree, and each that writes the files of a
`land` or moves its branch, therefore holds a lock on
`worktree/orders/<id>.lock` in the state directory, as its standard input, for as long as it runs. Until it
ends the order is `running`, and no second Git starts for it.

An operator may clear an interrupted creation with `worktree reconcile`; the same order then creates the
tree anew, because nobody was told of the first one.

A checkout is made and completed with the `git reset --hard` that `git worktree add` runs itself. Nobody
was told the path before. A file Git does not track there stays, a change to one it tracks does not, and a
tree that somebody put on a branch or another commit meanwhile is refused as `tree-not-made`.

## The first version

The service answers a line in the version the line names. Version 0.25.0 released `orders/1`, and version 0.26.0
adds `orders/2`. The first one stays as it was, octet for octet:

- Its lines and answers have `"version":1`, and a line has at most 4096 octets.
- A `make` starts from a `keep` or from a `join` in conflict. The id of a `joined` one is `start-unknown`.
- It has no `land`: that is `order-unknown`, and a line with `join`, `title` or `body` is `order-not-readable`.
- A `show` is of a `join` alone. A line with `files` is `order-not-readable`.
- An answer has no `landed`, `join` or `branch`, and no `look` asks Git what has landed. A `look` at the id of a
  `land` is `id-unknown`.

Everything else on this page holds for both, what counts among the `trees` included, and both work on the same
orders: a tree made in one version is finished in the other. An id that a `land` has is `id-has-other-content` for
an order of the first version too.
