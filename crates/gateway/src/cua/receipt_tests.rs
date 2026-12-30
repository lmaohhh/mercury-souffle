//! Synthetic receipt consumers; fixture bytes are never executable compatibility evidence.
use super::*;

const FILES: &[&str] = &["cua-driver.exe","cua-driver-uia.exe","cua_driver_sdk.dll",
    "cua_driver_node_runtime.node","cua_driver_abi.h","LICENSE","THIRD_PARTY_NOTICES.md"];

fn fixture(root: &Path) -> (PathBuf, Value) {
    let driver = root.join("cua-driver"); fs::create_dir_all(&driver).unwrap();
    let executable = root.join("Mercury.exe"); fs::write(&executable,b"synthetic launcher").unwrap();
    let mut files = serde_json::Map::new();
    for name in FILES {
        let path = driver.join(name); fs::write(&path,format!("synthetic fixture {name}")).unwrap();
        files.insert((*name).into(),sha256_file(&path).unwrap().into());
    }
    (executable,json!({"package":"cua-driver","version":"0.88.2","binary":"cua-driver.exe",
        "archive_sha256":"e272d0aa91465354887c0b9c6091b972224910341482427486fff2c07d53895b",
        "release_commit":"f5c4e1bfbe292157595242c554881ab4505c30e0","files":files}))
}

fn consume(executable: &Path, receipt: &Value) -> CuaResult<Option<PathBuf>> {
    fs::write(executable.parent().unwrap().join("cua-driver/mercury-cua-driver.json"),
        serde_json::to_vec(receipt).unwrap()).unwrap();
    bundled_driver_from_executable(executable)
}

#[test]
fn receipt_exact_pins_required_members_and_portable_paths_fail_closed() {
    let root = std::env::temp_dir().join(format!("mercury-cua-negative-{}",std::process::id()));
    let (executable,receipt) = fixture(&root);
    assert_eq!(consume(&executable,&receipt).unwrap(),Some(root.join("cua-driver/cua-driver.exe")));
    for (key,bad,code) in [
        ("archive_sha256",json!("b".repeat(64)),"driver_receipt_mismatch"),
        ("release_commit",json!("a".repeat(40)),"driver_receipt_mismatch"),
        ("archive_sha256",json!("wrong"),"driver_receipt_invalid"),
        ("version",json!("0.76.3"),"driver_receipt_mismatch"),
        ("package",json!("other"),"driver_receipt_mismatch"),
    ] {
        let mut bad_receipt = receipt.clone(); bad_receipt[key] = bad;
        assert_eq!(consume(&executable,&bad_receipt).unwrap_err().code,code);
    }
    for name in FILES {
        let mut omitted = receipt.clone(); omitted["files"].as_object_mut().unwrap().remove(*name);
        assert_eq!(consume(&executable,&omitted).unwrap_err().code,"driver_payload_incomplete");
        let path = root.join("cua-driver").join(name);
        let bytes = fs::read(&path).unwrap(); fs::remove_file(&path).unwrap();
        let error = consume(&executable,&receipt).unwrap_err();
        assert_eq!(error.code,if *name == "cua-driver.exe" {"driver_path_unavailable"} else {"driver_payload_incomplete"});
        fs::write(path,bytes).unwrap();
    }
    for relative in ["../outside","nested/../outside","nested\\..\\outside","C:\\outside","/outside","\\\\host\\outside"] {
        let mut bad_receipt = receipt.clone();
        bad_receipt["files"][relative] = "0".repeat(64).into();
        assert_eq!(consume(&executable,&bad_receipt).unwrap_err().code,"driver_receipt_invalid");
    }
    let mut unknown = receipt.clone(); unknown["unexpected"] = true.into();
    assert_eq!(consume(&executable,&unknown).unwrap_err().code,"driver_receipt_invalid");
    fs::remove_dir_all(root).unwrap();
}
