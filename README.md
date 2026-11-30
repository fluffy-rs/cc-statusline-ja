# cc-statusline-ja

[Claude Code](https://code.claude.com/docs/ja/overview) 用の日本語[ステータスライン](https://code.claude.com/docs/ja/statusline)です。

```
Opus 5.5 high │ $1.23 │ ctx ⣿⣿⣿⣄     43% 85.2k │ 5h ⣿        13% → 10:01 │ 7d ⣿⣿⣿⣿⣿    63% → 12/4（金）8:01
```

## 表示内容

| 項目 | 内容 |
| --- | --- |
| モデル | モデル名と effort レベル |
| `$` | セッションのコスト(USD) |
| `ctx` | コンテキストウィンドウの使用率と入力トークン数 |
| `5h` | 5時間レート制限の使用率とリセット時刻 |
| `7d` | 7日間レート制限の使用率とリセット時刻 |

- 使用率は点字のバーで表示し、使用率に応じて緑から赤へ色が変わります
- リセット時刻が今日でない場合は日付と曜日を付けます(`12/4（金）8:01`)
- 環境変数 `COLUMNS` が設定されていると、幅に収まるようにバーや日付を省き、それでも収まらなければ折り返します

```
Opus 5.5 high │ $1.23
ctx 43% 85.2k │ 5h 13% → 10:01
7d 63% → （金）8:01
```

## インストール

[Rust](https://www.rust-lang.org/tools/install) が必要です。

```sh
cargo install --git https://github.com/fluffy-rs/cc-statusline-ja
```

`~/.claude/settings.json` に次の設定を追加します。

```json
{
  "statusLine": {
    "type": "command",
    "command": "~/.cargo/bin/cc-statusline-ja"
  }
}
```

## ライセンス

[MIT](LICENSE)
