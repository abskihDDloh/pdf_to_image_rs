# pdf_to_image_rs
pdfから画像ファイルを取り出すコマンドのrust版。

リリースビルド用コマンド。
```
cargo build --release
```
実行例(カレントディレクトリ内の全pdfファイルから画像を取り出す。)
```
pdf_to_image_rs --pdfdir `pwd`
```

テストは `cargo test` で実行する。`test_pdf/correct_pdf` 内の各PDFには、
抽出可能な画像を1つ以上含めること。テスト時の画像は一時ディレクトリに出力する。
`jpg_pdf.pdf` はJPG画像1件、`png_pdf_pdf-1.7.pdf` はPNG画像1件の抽出を確認する。
