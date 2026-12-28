# リリースのしかた

`v1.2.3` の形のタグを push すると、`.github/workflows/release.yml` がインストーラーをビルドし、署名して GitHub のリリースに置く。インストール済みのアプリは、署名を確認できたものだけを自動で入れる。

## 初めに 1 回だけ：署名の鍵を作る

鍵は人が作り、AI やリポジトリのファイルには渡さない。秘密鍵を失うと、インストール済みのアプリを自動で更新できなくなるので、控えを安全な場所に残す。

1. Ubuntu 24.04（WSL でもよい）で `sudo apt install minisign` を実行し、`minisign -G -p kenbun.pub -s kenbun.key` で鍵を作る（パスワードを決める）。minisign 2 以降は、新しい鍵の方式が CI の minisign で読めない SLH-DSA になるので使わない。鍵の方式は Ed25519 にする。公開鍵は配布したアプリに入り、後から替えにくい。
2. GitHub のリポジトリの Settings → Secrets and variables → Actions で、次を登録する。

| 種類 | 名前 | 内容 |
|---|---|---|
| Variables | `KENBUN_PUBLIC_KEY` | `kenbun.pub` の内容（2 行とも） |
| Secrets | `KENBUN_SIGNING_KEY` | `kenbun.key` の内容（2 行とも） |
| Secrets | `KENBUN_SIGNING_PASSWORD` | 決めたパスワード |

## リリースのたびに

1. `Cargo.toml` の `version` を上げ、`cargo check` で `Cargo.lock` も更新してコミットする。
2. 同じバージョンのタグ（`v` を付ける）を push する。

## 注意

- 公開鍵なしでビルドしたアプリは、どの更新も受け付けない。
- 実行ファイルに Windows のコード署名は付けていない。初めて実行するときに、SmartScreen の警告が出ることがある。
