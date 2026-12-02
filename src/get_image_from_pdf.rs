use crate::get_thread_id::get_thread_id_number;
use crate::set_workers_limit::get_sub_workers_limit;

use file_method::check_path::is_valid_file;

use chrono::{self, Utc};
use log::{error, info, log_enabled, warn, Level};
use pdf::any::AnySync;
use pdf::backend::Backend;
use pdf::file::Cache;
use pdf::file::File as PdfFile;
use pdf::file::Log;
use pdf::{error::PdfError, file::FileOptions, object::PageRc};
use pdf_extract::{page_images, ImageData};
use regex::{Captures, Regex};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::thread;
use threadpool::ThreadPool;

const PDF_STREAM_SIZE_LIMIT: usize = 10 * 1024 * 1024;

///PDFファイルから画像を取得する。
/// # Arguments
/// * `pdf_file_path` - PDFファイルのパス。
/// # Returns
/// * 成功時:0
/// * 失敗時:以下のエラーコード。
/// * 1:ページ取得失敗もしくはページ内画像取得失敗。
/// * 20:PDFファイルのフルパス取得失敗。
/// * 21:ディレクトリ作成失敗。
/// * 22:PDFファイルオープン失敗。
/// * 23:CPU情報取得失敗。
///
pub fn get_images(pdf_file_path: &Path) -> u32 {
    let mut return_value: u32 = 0;
    let start_time: i64 = Utc::now().timestamp_micros();
    let my_thread_id: std::thread::ThreadId = thread::current().id();

    //受け取ったファイルのパスをフルパスに変換する。
    let pdf_path = match is_valid_file(pdf_file_path) {
        Ok(path) => path,
        Err(e) => {
            error!(
                "COULD NOT GET PDF FULL PATH. FILE: {} ERR: {}",
                pdf_file_path.display(),
                e
            );
            return 20;
        }
    };

    //pdf_pathから拡張子を取り除く。
    let dest_dir_path: Arc<PathBuf> = Arc::new(pdf_path.with_extension(""));
    //dest_dir_pathの示すディレクトリが存在していない場合はディレクトリを作成する。
    if !dest_dir_path.is_dir() {
        match std::fs::create_dir_all(dest_dir_path.as_ref()) {
            Ok(_) => {}
            Err(e) => {
                error!(
                    "COULD NOT CREATE DIRECTORY. DIRECTORY: {} ERR: {}",
                    dest_dir_path.display(),
                    e
                );
                return 21;
            }
        }
    } else {
        info!(
            "DIRECTORY ALREADY EXISTS. IGNORE THIS FILE. DIRECTORY: {} FILE : {}",
            dest_dir_path.display(),
            pdf_path.display()
        );
        return 0;
    };

    //PDFファイルを開く
    let parse_options = pdf::object::ParseOptions {
        object_size_limit: PDF_STREAM_SIZE_LIMIT,
        ..pdf::object::ParseOptions::strict()
    };
    let file = Arc::new(
        match FileOptions::cached()
            .parse_options(parse_options)
            .open(&pdf_path)
        {
            Ok(file) => file,
            Err(e) => {
                error!(
                    "COULD NOT OPEN PDF FILE. FILE: {} ERR: {}",
                    pdf_path.display(),
                    e
                );
                return 22;
            }
        },
    );

    //let pool = ThreadPool::new(1);
    let sub_workers_limit = match get_sub_workers_limit(50.0) {
        Ok(limit) => limit,
        Err(e) => {
            error!("COULD NOT DETERMINE SUB WORKER LIMIT. ERR: {}", e);
            return 23;
        }
    };
    let pool = ThreadPool::new(sub_workers_limit);
    let image_hash_list: Arc<RwLock<HashSet<Arc<[u8]>>>> = Arc::new(RwLock::new(HashSet::new()));
    let mut page_counter: u64 = 0;

    for page in file.pages() {
        page_counter += 1;
        let page: PageRc = match page {
            Ok(page) => page,
            Err(e) => {
                warn!(
                    "COULD NOT GET PAGE. IT IGNORED. PAGE: {} FILE: {} ERR: {}",
                    pdf_path.display(),
                    page_counter,
                    e
                );
                if return_value == 0 {
                    return_value = 1;
                    if log::log_enabled!(log::Level::Debug) {
                        info!("RETURN VALUE : {}", return_value);
                    }
                }
                continue;
            }
        };

        // 以下のように参照を作成してクロージャに渡す。
        let file_ref = Arc::clone(&file);
        let image_hash_list_ref = Arc::clone(&image_hash_list);
        let dest_dir_path_ref = Arc::clone(&dest_dir_path);
        let pdf_parh_string: String = pdf_path.display().to_string();

        //get_images_from_page()を使ってスレッドを生成して画像を取得する。
        // スレッドプールにタスクを追加。
        pool.execute(move || {
            match get_images_from_page(
                &page,
                file_ref,
                image_hash_list_ref,
                dest_dir_path_ref,
                &my_thread_id,
                start_time,
                page_counter,
            ) {
                Ok(result) => {
                    if log_enabled!(Level::Debug) {
                        info!(
                            "PAGE PROCESS COMPLETE. PAGE: {} FILE : {} RESULT : {}",
                            page_counter, pdf_parh_string, result
                        )
                    }
                }
                Err(e) => {
                    error!(
                        "PAGE PROCESS ERROR. PAGE: {} FILE : {} ERR : {}",
                        page_counter, pdf_parh_string, e
                    );
                    if return_value == 0 {
                        return_value = 1;
                        if log::log_enabled!(log::Level::Debug) {
                            info!("RETURN VALUE : {}", return_value);
                        }
                    }
                }
            }
        });
    }
    // 全てのタスクが終了するのを待つ。
    pool.join();
    let end_time: i64 = Utc::now().timestamp_micros();
    let elapsed_time: i64 = end_time - start_time;
    info!(
        "ALL THREADS FINISHED. FILE: {} ELAPSED_TIME : {}",
        pdf_path.display(),
        elapsed_time
    );
    return_value
}

///PDFファイルのページから画像を取得する。
/// # Arguments
/// * `page` - PDFファイルのページ。
/// * `file` - PDFファイル。
/// * `images_kvs` - 画像データのハッシュセット。(スレッド感で共有するためArc<RwLock<HashSet<Arc<[u8]>>>>)
/// * `dest_dir_path` - 画像ファイルの保存先ディレクトリ。
/// * `parent_thread_id` - 親スレッドのID(保存する画像のファイル名に使用するため)。
/// * `unixtime_val` - 現在時刻のUNIXTIME(保存する画像のファイル名に使用するため)。
/// * `page_count` - PDFのページ番号(保存する画像のファイル名に使用するため)。
/// # Returns
/// * 全ページの処理成功時:0
/// * 上記以外:0より大きい数字。
/// * (0以外の値には、少なくとも一部の画像取得に失敗した以外の意味はない。失敗の詳細はログに出力される。)
fn get_images_from_page<T, K, Y, L>(
    page: &PageRc,
    file: Arc<PdfFile<T, K, Y, L>>,
    images_kvs: Arc<RwLock<HashSet<Arc<[u8]>>>>,
    dest_dir_path: Arc<PathBuf>,
    parent_thread_id: &std::thread::ThreadId,
    unixtime_val: i64,
    page_count: u64,
) -> Result<u32, PdfError>
where
    T: Backend,
    K: Cache<std::result::Result<AnySync, Arc<PdfError>>>,
    Y: Cache<std::result::Result<Arc<[u8]>, Arc<PdfError>>>,
    L: Log,
{
    let mut return_value: u32 = 0;
    let re = Regex::new(r"\d+").unwrap();
    let my_thread_id: std::thread::ThreadId = thread::current().id();
    let resolver = file.resolver();
    let images = page_images(&resolver, page, (page_count - 1) as u32)?;
    if log_enabled!(Level::Debug) {
        log::info!(
            "THIS PAGE IMAGES COUNT. PAGE : {} IMAGES: {}",
            page_count,
            images.len()
        );
    }

    for (index, image) in images.iter().enumerate() {
        let image_count = index + 1;
        let object_name = image
            .name
            .as_ref()
            .map(|name| name.0.as_str())
            .unwrap_or("inline");
        let data = match &image.data {
            ImageData::Encoded { bytes, .. } | ImageData::Samples(bytes) => Arc::clone(bytes),
        };

        //PDFファイル内の同じ画像はスキップする。
        {
            let read_set = images_kvs.read().unwrap();
            if read_set.contains(&data) {
                if log_enabled!(Level::Debug) {
                    info!(
                        "IMAGE FILE ALREADY EXISTS. OBJECT_NAME: {} DEST_PATH : {} PAGE: {} IMAGE_COUNT : {}",
                        object_name,
                        dest_dir_path.display(),
                        page_count,
                        image_count
                    );
                }
                continue;
            }
        }
        {
            //まだ処理されていない画像であればHashSetの書き込みロックを取得して再確認する。
            let mut write_set = images_kvs.write().unwrap();
            if write_set.contains(&data) {
                if log_enabled!(Level::Debug) {
                    info!(
                        "IMAGE FILE ALREADY EXISTS. OBJECT_NAME: {} DEST_PATH : {} PAGE: {} IMAGE_COUNT : {}",
                        object_name,
                        dest_dir_path.display(),
                        page_count,
                        image_count
                    );
                }
                continue;
            }

            //埋め込みオブジェクト名の数字を6桁に変換する。
            let converted_embbeded_object_name: std::borrow::Cow<str> =
                re.replace_all(object_name, |caps: &Captures| {
                    let num: u32 = (caps[0]).parse().unwrap();
                    format!("{:06}", num)
                });

            let save_path = dest_dir_path.join(format!(
                "image_{}_{}_{:06}_{:06}_{:06}_{:06}.{}",
                unixtime_val,
                converted_embbeded_object_name,
                image_count,
                page_count,
                get_thread_id_number(parent_thread_id),
                get_thread_id_number(&my_thread_id),
                image.extension()
            ));

            if let Err(e) = image.write_to(&resolver, &save_path) {
                warn!(
                    "COULD NOT WRITE IMAGE FILE. OBJECT_NAME: {} DEST_PATH : {} PAGE: {} IMAGE_COUNT : {} ERR: {}",
                    object_name, save_path.display(), page_count, image_count, e
                );
                return_value += 1;
                continue;
            }
            if log_enabled!(Level::Debug) {
                info!(
                    "IMAGE FILE WRITTEN. OBJECT_NAME: {} DEST_PATH : {} PAGE: {} IMAGE_COUNT : {}",
                    object_name,
                    save_path.display(),
                    page_count,
                    image_count
                );
            }

            //ファイルの書き込みに成功したらHashSetに画像データのハッシュを追加する。
            write_set.insert(data.clone());
            if log_enabled!(Level::Debug) {
                info!(
                    "NEW HASH INSERTED. OBJECT_NAME: {} DEST_PATH: {} PAGE: {} IMAGE_COUNT : {} HASHSET_LENGTH: {}",
                    object_name,
                    dest_dir_path.display(),
                    page_count,
                    image_count,
                    write_set.len()
                );
            }
        }
    }
    Ok(return_value)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fs;
    use std::path::Path;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test_log::test]
    /// テスト用ディレクトリ内の各PDFから画像を取得できることを確認する。
    fn test_get_images_valid_pdf() {
        let fixture_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("test_pdf/correct_pdf");
        let pdf_files: Vec<_> = fs::read_dir(&fixture_dir)
            .expect("Unable to read PDF fixture directory")
            .map(|entry| entry.expect("Unable to read PDF fixture entry").path())
            .filter(|path| {
                path.is_file()
                    && path
                        .extension()
                        .and_then(|extension| extension.to_str())
                        .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
            })
            .collect();
        assert!(
            !pdf_files.is_empty(),
            "No PDF fixtures in {}",
            fixture_dir.display()
        );
        let expected_images = [("jpg_pdf.pdf", "jpg"), ("png_pdf_pdf-1.7.pdf", "png")];
        for (name, _) in expected_images {
            assert!(
                pdf_files
                    .iter()
                    .any(|path| path.file_name() == Some(name.as_ref())),
                "Missing PDF fixture: {}",
                name
            );
        }

        let unique_id = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("System time is before UNIX epoch")
            .as_nanos();
        let temp_dir = std::env::temp_dir().join(format!(
            "pdf_to_image_rs_test_{}_{}",
            std::process::id(),
            unique_id
        ));
        fs::create_dir(&temp_dir).expect("Unable to create temporary test directory");

        let mut failures = Vec::new();
        for (index, fixture) in pdf_files.iter().enumerate() {
            let case_dir = temp_dir.join(index.to_string());
            fs::create_dir(&case_dir).expect("Unable to create temporary case directory");
            let pdf_path = case_dir.join(fixture.file_name().expect("PDF has no file name"));
            fs::copy(fixture, &pdf_path).expect("Unable to copy PDF fixture");

            let result = get_images(&pdf_path);
            if result != 0 {
                failures.push(format!(
                    "{}: extraction returned {}",
                    fixture.display(),
                    result
                ));
                continue;
            }

            let output_dir = pdf_path.with_extension("");
            let output_files: Vec<_> = fs::read_dir(&output_dir)
                .expect("Unable to read extraction output directory")
                .map(|entry| {
                    entry
                        .expect("Unable to read extraction output entry")
                        .path()
                })
                .filter(|path| path.is_file())
                .collect();
            let has_image = output_files.iter().any(|path| {
                path.extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| {
                        ["jpg", "jp2", "jbig2", "g4", "png"].contains(&extension)
                    })
                    && path
                        .metadata()
                        .expect("Unable to read image metadata")
                        .len()
                        > 0
            });
            if !has_image {
                failures.push(format!("{}: no extracted image", fixture.display()));
            }

            if let Some((_, extension)) = expected_images
                .iter()
                .find(|(name, _)| fixture.file_name() == Some(name.as_ref()))
            {
                if output_files.len() != 1
                    || output_files[0].extension() != Some(extension.as_ref())
                {
                    failures.push(format!(
                        "{}: expected one .{} image, got {:?}",
                        fixture.display(),
                        extension,
                        output_files
                    ));
                }
            }
        }

        fs::remove_dir_all(&temp_dir).expect("Unable to remove temporary test directory");
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test_log::test]
    fn test_get_images_invalid_pdf() {
        let pdf_file_path = Path::new("path/to/invalid.pdf");
        let result = get_images(pdf_file_path);
        assert_ne!(result, 0);
    }

    #[test_log::test]
    fn test_get_images_existing_directory() {
        let pdf_file_path = Path::new("test_pdf/correct_pdf");
        let result = get_images(pdf_file_path);
        assert_eq!(result, 20);
    }

    #[test_log::test]
    fn test_get_images_non_existing_directory() {
        let pdf_file_path = Path::new("path/to/non_existing_directory");
        let result = get_images(pdf_file_path);
        assert_ne!(result, 0);
    }
}
