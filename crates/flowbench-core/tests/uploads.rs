use std::fs;

use flowbench_core::*;

const TINY_PNG: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D,
];

#[test]
fn detects_supported_image_magic_bytes_and_rejects_svg() {
    assert_eq!(detect_image_format(TINY_PNG), Some(DetectedImageFormat::Png));
    assert_eq!(
        detect_image_format(&[0xFF, 0xD8, 0xFF, 0xE0]),
        Some(DetectedImageFormat::Jpeg)
    );
    assert_eq!(
        detect_image_format(b"GIF89a\x01\x00"),
        Some(DetectedImageFormat::Gif)
    );
    assert_eq!(
        detect_image_format(b"RIFF\x24\x00\x00\x00WEBP"),
        Some(DetectedImageFormat::Webp)
    );
    assert_eq!(detect_image_format(b"<svg xmlns='http://www.w3.org/2000/svg'/>"), None);
    assert_eq!(detect_image_format(b"plain text"), None);
}

#[test]
fn builds_and_validates_safe_stored_image_names() {
    let name = build_stored_image_name(Some("My Screen Shot (1).PNG"), "png");
    assert!(name.ends_with("_my-screen-shot-1.png"), "{name}");
    assert!(is_valid_stored_image_name(&name));

    let zh = build_stored_image_name(Some("错误截图.png"), "png");
    assert!(zh.ends_with("_image.png"), "{zh}");
    assert!(is_valid_stored_image_name(&zh));

    assert!(!is_valid_stored_image_name("../secret.png"));
    assert!(!is_valid_stored_image_name("foo/bar.png"));
    assert!(!is_valid_stored_image_name("evil.svg"));
    assert!(!is_valid_stored_image_name(".hidden.png"));
}

#[test]
fn stages_uploaded_images_including_paths_with_spaces_and_ignores_outside_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let uploads = tmp.path().join("Application Support").join("FlowBench").join("uploads");
    let worktree = tmp.path().join("wt-1");
    let secret = tmp.path().join("secret.png");
    fs::create_dir_all(&uploads).unwrap();
    fs::create_dir_all(&worktree).unwrap();

    let img1 = build_stored_image_name(Some("login-error.png"), "png");
    let img2 = build_stored_image_name(Some("console.webp"), "webp");
    let img1_path = uploads.join(&img1);
    let img2_path = uploads.join(&img2);
    fs::write(&img1_path, TINY_PNG).unwrap();
    fs::write(&img2_path, b"RIFF\x24\x00\x00\x00WEBP").unwrap();
    fs::write(&secret, TINY_PNG).unwrap();

    let body = format!(
        "复现截图：\n\n![login-error.png](<{}>)\n![console.webp](/api/v1/uploads/{})\n![dup](<{}>)\n![outside]({})\n![remote](https://example.com/a.png)\n```\n![in-code](<{}>)\n```",
        img1_path.display(),
        img2,
        img1_path.display(),
        secret.display(),
        img1_path.display(),
    );

    let prepared = prepare_worktree_attachments(&body, &uploads, &worktree);
    assert_eq!(prepared.attachments.len(), 2);
    assert_eq!(prepared.attachments[0].stored_name, img1);
    assert_eq!(
        prepared.attachments[0].worktree_rel_path,
        format!(".flowbench/attachments/{img1}")
    );
    assert!(prepared.attachments[0].worktree_abs_path.is_file());
    assert_eq!(prepared.attachments[1].stored_name, img2);
    assert!(prepared.attachments[1].worktree_abs_path.is_file());

    // Body rewrites uploaded images to worktree-relative paths, while leaving outside/remote/code untouched.
    assert!(
        prepared
            .rewritten_body
            .contains(&format!("![login-error.png](.flowbench/attachments/{img1})")),
        "{}",
        prepared.rewritten_body
    );
    assert!(
        prepared
            .rewritten_body
            .contains(&format!("![console.webp](.flowbench/attachments/{img2})")),
        "{}",
        prepared.rewritten_body
    );
    assert!(prepared.rewritten_body.contains(&format!("![outside]({})", secret.display())));
    assert!(prepared.rewritten_body.contains("![remote](https://example.com/a.png)"));
    assert!(
        prepared
            .rewritten_body
            .contains(&format!("![in-code](<{}>)", img1_path.display()))
    );
}

#[test]
fn extracts_referenced_upload_names_across_markdown_links_raw_urls_and_ignores_outside_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let uploads = tmp
        .path()
        .join("Application Support")
        .join("FlowBench")
        .join("uploads");
    let nested = uploads.join("sub");
    let outside = tmp.path().join("secret.png");
    fs::create_dir_all(&nested).unwrap();
    fs::write(&outside, TINY_PNG).unwrap();

    let img1 = build_stored_image_name(Some("login-error.png"), "png");
    let img2 = build_stored_image_name(Some("console.webp"), "webp");
    let img3 = build_stored_image_name(Some("linked.jpg"), "jpg");
    let img4 = build_stored_image_name(Some("inline.gif"), "gif");
    let img5 = build_stored_image_name(Some("fenced.png"), "png");
    let nested_img = build_stored_image_name(Some("nested.png"), "png");

    let img1_path = uploads.join(&img1);
    let img3_encoded = format!(
        "file://{}",
        uploads
            .join(&img3)
            .to_string_lossy()
            .replace(' ', "%20")
    );
    let body = format!(
        "![shot](<{}>)\n\
         ![api](/api/v1/uploads/{}?token=abc#frag)\n\
         [see]({})\n\
         <img src=\"/api/v1/uploads/{}\">\n\
         ```\n![fenced](<{}>)\n```\n\
         ![outside](<{}>)\n\
         ![traversal](<{}/../secret.png>)\n\
         ![nested](<{}>)\n\
         ![remote](https://example.com/a.png)",
        img1_path.display(),
        img2,
        img3_encoded,
        img4,
        uploads.join(&img5).display(),
        outside.display(),
        uploads.display(),
        nested.join(&nested_img).display(),
    );

    let names = extract_referenced_upload_names(&body, &uploads);
    assert!(names.contains(&img1), "missing img1: {names:?}");
    assert!(names.contains(&img2), "missing img2: {names:?}");
    assert!(names.contains(&img3), "missing img3: {names:?}");
    assert!(names.contains(&img4), "missing img4: {names:?}");
    assert!(names.contains(&img5), "missing img5: {names:?}");
    assert!(!names.contains(&nested_img), "nested subdir must be ignored");
    assert!(!names.contains("secret.png"), "outside file must be ignored");
    assert_eq!(names.len(), 5, "unexpected names: {names:?}");
}

#[test]
fn remove_uploaded_image_if_safe_deletes_regular_files_and_refuses_symlinks_and_traversals() {
    let tmp = tempfile::tempdir().unwrap();
    let uploads = tmp.path().join("uploads");
    let outside = tmp.path().join("outside.png");
    fs::create_dir_all(&uploads).unwrap();
    fs::write(&outside, TINY_PNG).unwrap();

    let canonical_uploads = fs::canonicalize(&uploads).unwrap();

    let valid_name = build_stored_image_name(Some("ok.png"), "png");
    let valid_path = uploads.join(&valid_name);
    fs::write(&valid_path, TINY_PNG).unwrap();

    // Deletes valid regular file and reports reclaimed bytes.
    let reclaimed =
        remove_uploaded_image_if_safe(&uploads, Some(&canonical_uploads), &valid_name).unwrap();
    assert_eq!(reclaimed, Some(TINY_PNG.len() as u64));
    assert!(!valid_path.exists());

    // Missing file is a clean no-op.
    assert_eq!(
        remove_uploaded_image_if_safe(&uploads, Some(&canonical_uploads), &valid_name).unwrap(),
        None
    );

    // Rejects traversal / hidden / unsupported filenames.
    assert_eq!(
        remove_uploaded_image_if_safe(&uploads, Some(&canonical_uploads), "../outside.png").unwrap(),
        None
    );
    assert_eq!(
        remove_uploaded_image_if_safe(&uploads, Some(&canonical_uploads), ".DS_Store").unwrap(),
        None
    );
    assert!(outside.exists());

    // Refuses to remove a directory even if named like an image.
    let dir_name = build_stored_image_name(Some("dir.png"), "png");
    let dir_path = uploads.join(&dir_name);
    fs::create_dir_all(&dir_path).unwrap();
    assert_eq!(
        remove_uploaded_image_if_safe(&uploads, Some(&canonical_uploads), &dir_name).unwrap(),
        None
    );
    assert!(dir_path.is_dir());

    // Refuses to delete symlinks (and never touches their outside target).
    #[cfg(unix)]
    {
        let link_name = build_stored_image_name(Some("link.png"), "png");
        let link_path = uploads.join(&link_name);
        std::os::unix::fs::symlink(&outside, &link_path).unwrap();
        assert_eq!(
            remove_uploaded_image_if_safe(&uploads, Some(&canonical_uploads), &link_name).unwrap(),
            None
        );
        assert!(link_path.symlink_metadata().is_ok());
        assert!(outside.exists());
    }
}
