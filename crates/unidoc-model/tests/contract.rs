use unidoc_model::*;

#[test]
fn json_contract_round_trips_and_omits_empty_fields() {
    let mut doc = Document::new("unidoc", "file.pdf");
    let mut block = Block::paragraph("Hello", [1.0, 2.0, 3.0, 4.0]);
    block.runs = vec![TextRun {
        text: "Hello".into(),
        bold: true,
        ..Default::default()
    }];
    block.lines = vec![TextLine {
        text: "Hello".into(),
        bbox: [1.0, 2.0, 3.0, 4.0],
        runs: block.runs.clone(),
        ..Default::default()
    }];
    doc.pages.push(Page {
        number: 1,
        width: 595.28,
        height: 841.89,
        blocks: vec![block],
        ..Default::default()
    });
    let v = serde_json::to_value(&doc).unwrap();
    assert_eq!(v["schema"], "pdftoall-document/1");
    assert_eq!(v["engine"], "unidoc");
    assert_eq!(v["pages"][0]["blocks"][0]["kind"], "paragraph");
    assert_eq!(v["pages"][0]["blocks"][0]["runs"][0]["bold"], true);
    assert!(v["pages"][0].get("furniture").is_none());
    assert!(v["pages"][0]["blocks"][0].get("marker").is_none());
    let back: Document = serde_json::from_value(v).unwrap();
    assert_eq!(back, doc);
}

#[test]
fn image_asset_uses_base64_and_decodes_back() {
    let asset = ImageAsset {
        data: b"PNG".to_vec(),
        ext: "png".into(),
        width: 10,
        height: 20,
    };
    let v = serde_json::to_value(&asset).unwrap();
    assert_eq!(v["data_b64"], "UE5H");
    assert!(v.get("data").is_none());
    assert_eq!(serde_json::from_value::<ImageAsset>(v).unwrap(), asset);
}

#[test]
fn default_table_cell_has_colspan_and_rowspan_one() {
    let cell = TableCell::default();
    assert_eq!((cell.colspan, cell.rowspan), (1, 1));
    let v = serde_json::to_value(&cell).unwrap();
    assert_eq!(v["colspan"], 1);
    assert_eq!(v["rowspan"], 1);
}

#[test]
fn missing_fields_deserialize_to_defaults() {
    let v = serde_json::json!({
        "schema": "pdftoall-document/1",
        "engine": "unidoc",
        "source": "file.pdf",
        "pages": [{
            "number": 1,
            "width": 595.28,
            "height": 841.89,
            "blocks": [{"kind": "heading", "bbox": [1.0, 2.0, 3.0, 4.0]}]
        }]
    });
    let doc: Document = serde_json::from_value(v).unwrap();
    let block = &doc.pages[0].blocks[0];
    assert_eq!(block.kind, BlockKind::Heading);
    assert_eq!(block.bbox, [1.0, 2.0, 3.0, 4.0]);
    assert_eq!(block.text, "");
    assert!(block.table.is_none());
    assert_eq!(doc.pages[0].furniture, Vec::<Block>::new());
    assert!(doc.pages[0].background.is_none());

    let cell: TableCell = serde_json::from_value(serde_json::json!({"text": "A"})).unwrap();
    assert_eq!((cell.rowspan, cell.colspan), (1, 1));
    assert_eq!(cell.text, "A");

    let asset: ImageAsset = serde_json::from_value(serde_json::json!({"ext": "png"})).unwrap();
    assert!(asset.data.is_empty());
    assert_eq!(asset.width, 0);

    let doc: Document = serde_json::from_value(serde_json::json!({})).unwrap();
    assert_eq!(doc.schema, SCHEMA);
}

#[test]
fn mandatory_fields_are_always_serialized() {
    let v = serde_json::to_value(Document::new("unidoc", "file.pdf")).unwrap();
    assert_eq!(v["schema"], SCHEMA);
    assert_eq!(v["engine"], "unidoc");
    assert_eq!(v["source"], "file.pdf");
    assert_eq!(v["pages"], serde_json::json!([]));
    assert!(v.get("title").is_none());
    assert!(v.get("scanned").is_none());

    let block = Block::new(BlockKind::Bullet, [0.0, 0.0, 0.0, 0.0]);
    let v = serde_json::to_value(&block).unwrap();
    assert_eq!(
        v,
        serde_json::json!({"kind": "bullet", "bbox": [0.0, 0.0, 0.0, 0.0]})
    );

    let page = Page::default();
    let v = serde_json::to_value(&page).unwrap();
    assert_eq!(v["number"], 0);
    assert_eq!(v["width"], 0.0);
    assert_eq!(v["height"], 0.0);
    assert_eq!(v["blocks"], serde_json::json!([]));

    let v = serde_json::to_value(Table::default()).unwrap();
    assert_eq!(v, serde_json::json!({"rows": []}));

    let v = serde_json::to_value(ImageAsset::default()).unwrap();
    assert_eq!(
        v,
        serde_json::json!({"data_b64": "", "ext": "", "width": 0, "height": 0})
    );

    let v = serde_json::to_value(TextRun::default()).unwrap();
    assert_eq!(v, serde_json::json!({"text": ""}));

    let heading: BlockKind = serde_json::from_value(serde_json::json!("footer")).unwrap();
    assert_eq!(heading, BlockKind::Footer);
}
