//! 封面手动框选去字：本地 MI-GAN / LaMa ONNX 推理（不依赖第三方 API）。
//! MI-GAN 与 LaMa INT8 随安装包资源内置；LaMa FP32 可选下载后导入到应用数据目录。

use super::*;

use std::ffi::{c_char, c_void, CStr, CString};
use std::io::Read;
use std::sync::OnceLock;
use sha2::{Digest, Sha256};
use tauri::Manager;

const INPAINT_MODEL_SIZE: usize = 512;
const ORT_TENSOR_FLOAT: i32 = 1;
const ORT_TENSOR_UINT8: i32 = 2;
const ORT_DEVICE_ALLOCATOR: i32 = 0;
const ORT_MEM_TYPE_DEFAULT: i32 = 0;
const ORT_LOGGING_LEVEL_ERROR: i32 = 3;
const ORT_ENABLE_ALL: i32 = 99;

#[allow(non_snake_case)]
#[repr(C)]
struct OrtApiBase {
    GetApi: unsafe extern "system" fn(u32) -> *const OrtApi,
    GetVersionString: unsafe extern "system" fn() -> *const c_char,
}

/// ONNX Runtime C API 前 101 个槽位（与 1.18 头文件前缀一致；后续版本只追加字段）。
#[allow(non_snake_case, dead_code)]
#[repr(C)]
struct OrtApi {
    _f0: *const c_void,
    GetErrorCode: unsafe extern "system" fn(*const c_void) -> i32,
    GetErrorMessage: unsafe extern "system" fn(*const c_void) -> *const c_char,
    CreateEnv: unsafe extern "system" fn(i32, *const c_char, *mut *mut c_void) -> *mut c_void,
    _f4: *const c_void,
    _f5: *const c_void,
    _f6: *const c_void,
    _f7: *const c_void,
    CreateSessionFromArray: unsafe extern "system" fn(
        *const c_void,
        *const c_void,
        usize,
        *const c_void,
        *mut *mut c_void,
    ) -> *mut c_void,
    Run: unsafe extern "system" fn(
        *mut c_void,
        *const c_void,
        *const *const c_char,
        *const *const c_void,
        usize,
        *const *const c_char,
        usize,
        *mut *mut c_void,
    ) -> *mut c_void,
    CreateSessionOptions: unsafe extern "system" fn(*mut *mut c_void) -> *mut c_void,
    _f11: *const c_void,
    _f12: *const c_void,
    _f13: *const c_void,
    _f14: *const c_void,
    _f15: *const c_void,
    _f16: *const c_void,
    _f17: *const c_void,
    _f18: *const c_void,
    _f19: *const c_void,
    _f20: *const c_void,
    _f21: *const c_void,
    _f22: *const c_void,
    SetSessionGraphOptimizationLevel:
        unsafe extern "system" fn(*mut c_void, i32) -> *mut c_void,
    SetIntraOpNumThreads: unsafe extern "system" fn(*mut c_void, i32) -> *mut c_void,
    _f25: *const c_void,
    _f26: *const c_void,
    _f27: *const c_void,
    _f28: *const c_void,
    _f29: *const c_void,
    SessionGetInputCount: unsafe extern "system" fn(*const c_void, *mut usize) -> *mut c_void,
    SessionGetOutputCount: unsafe extern "system" fn(*const c_void, *mut usize) -> *mut c_void,
    _f32: *const c_void,
    _f33: *const c_void,
    _f34: *const c_void,
    _f35: *const c_void,
    SessionGetInputName: unsafe extern "system" fn(
        *const c_void,
        usize,
        *mut c_void,
        *mut *mut c_char,
    ) -> *mut c_void,
    SessionGetOutputName: unsafe extern "system" fn(
        *const c_void,
        usize,
        *mut c_void,
        *mut *mut c_char,
    ) -> *mut c_void,
    _f38: *const c_void,
    _f39: *const c_void,
    _f40: *const c_void,
    _f41: *const c_void,
    _f42: *const c_void,
    _f43: *const c_void,
    _f44: *const c_void,
    _f45: *const c_void,
    _f46: *const c_void,
    _f47: *const c_void,
    _f48: *const c_void,
    CreateTensorWithDataAsOrtValue: unsafe extern "system" fn(
        *const c_void,
        *mut c_void,
        usize,
        *const i64,
        usize,
        i32,
        *mut *mut c_void,
    ) -> *mut c_void,
    _f50: *const c_void,
    GetTensorMutableData: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> *mut c_void,
    _f52: *const c_void,
    _f53: *const c_void,
    _f54: *const c_void,
    _f55: *const c_void,
    _f56: *const c_void,
    _f57: *const c_void,
    _f58: *const c_void,
    _f59: *const c_void,
    GetTensorElementType: unsafe extern "system" fn(*const c_void, *mut i32) -> *mut c_void,
    GetDimensionsCount: unsafe extern "system" fn(*const c_void, *mut usize) -> *mut c_void,
    GetDimensions: unsafe extern "system" fn(*const c_void, *mut i64, usize) -> *mut c_void,
    _f63: *const c_void,
    _f64: *const c_void,
    GetTensorTypeAndShape: unsafe extern "system" fn(*const c_void, *mut *mut c_void) -> *mut c_void,
    _f66: *const c_void,
    _f67: *const c_void,
    _f68: *const c_void,
    CreateCpuMemoryInfo: unsafe extern "system" fn(i32, i32, *mut *mut c_void) -> *mut c_void,
    _f70: *const c_void,
    _f71: *const c_void,
    _f72: *const c_void,
    _f73: *const c_void,
    _f74: *const c_void,
    _f75: *const c_void,
    AllocatorFree: unsafe extern "system" fn(*mut c_void, *mut c_void) -> *mut c_void,
    _f77: *const c_void,
    GetAllocatorWithDefaultOptions: unsafe extern "system" fn(*mut *mut c_void) -> *mut c_void,
    _f79: *const c_void,
    _f80: *const c_void,
    _f81: *const c_void,
    _f82: *const c_void,
    _f83: *const c_void,
    _f84: *const c_void,
    _f85: *const c_void,
    _f86: *const c_void,
    _f87: *const c_void,
    _f88: *const c_void,
    _f89: *const c_void,
    _f90: *const c_void,
    _f91: *const c_void,
    ReleaseEnv: unsafe extern "system" fn(*mut c_void),
    ReleaseStatus: unsafe extern "system" fn(*mut c_void),
    ReleaseMemoryInfo: unsafe extern "system" fn(*mut c_void),
    ReleaseSession: unsafe extern "system" fn(*mut c_void),
    ReleaseValue: unsafe extern "system" fn(*mut c_void),
    _f97: *const c_void,
    ReleaseTypeInfo: unsafe extern "system" fn(*mut c_void),
    ReleaseTensorTypeAndShapeInfo: unsafe extern "system" fn(*mut c_void),
    ReleaseSessionOptions: unsafe extern "system" fn(*mut c_void),
}

extern "system" {
    fn OrtGetApiBase() -> *const OrtApiBase;
}

static ORT_API: OnceLock<Result<usize, String>> = OnceLock::new();

fn ort_api() -> Result<&'static OrtApi, String> {
    let cached = ORT_API.get_or_init(|| unsafe {
        let base = OrtGetApiBase();
        if base.is_null() {
            return Err("ONNX Runtime 入口不可用".to_string());
        }
        let base = &*base;
        let version_text = (base.GetVersionString)();
        let api_version = if version_text.is_null() {
            28
        } else {
            CStr::from_ptr(version_text)
                .to_string_lossy()
                .split('.')
                .nth(1)
                .and_then(|part| part.parse::<u32>().ok())
                .map(|minor| minor.clamp(18, 28))
                .unwrap_or(28)
        };
        let api = (base.GetApi)(api_version);
        if api.is_null() {
            return Err("ONNX Runtime API 版本不兼容".to_string());
        }
        Ok(api as usize)
    });
    match cached {
        Ok(ptr) => Ok(unsafe { &*(*ptr as *const OrtApi) }),
        Err(err) => Err(err.clone()),
    }
}

unsafe fn check_ort_status(api: &OrtApi, status: *mut c_void) -> Result<(), String> {
    if status.is_null() {
        return Ok(());
    }
    let msg_ptr = (api.GetErrorMessage)(status);
    let msg = if msg_ptr.is_null() {
        "ONNX Runtime 调用失败".to_string()
    } else {
        CStr::from_ptr(msg_ptr).to_string_lossy().into_owned()
    };
    (api.ReleaseStatus)(status);
    Err(msg)
}

struct OrtSession {
    api: &'static OrtApi,
    env: *mut c_void,
    session: *mut c_void,
    input_names: Vec<CString>,
    output_names: Vec<CString>,
}

unsafe impl Send for OrtSession {}

impl Drop for OrtSession {
    fn drop(&mut self) {
        unsafe {
            if !self.session.is_null() {
                (self.api.ReleaseSession)(self.session);
            }
            if !self.env.is_null() {
                (self.api.ReleaseEnv)(self.env);
            }
        }
    }
}

impl OrtSession {
    fn load(model_path: &Path) -> Result<Self, String> {
        let api = ort_api()?;
        let model_bytes = fs::read(model_path)
            .map_err(|err| format!("读取模型失败 {}: {}", model_path.display(), err))?;
        unsafe {
            let mut env: *mut c_void = std::ptr::null_mut();
            let log_id = CString::new("biliclipflow-inpaint").unwrap();
            check_ort_status(api, (api.CreateEnv)(ORT_LOGGING_LEVEL_ERROR, log_id.as_ptr(), &mut env))?;
            let mut opts: *mut c_void = std::ptr::null_mut();
            check_ort_status(api, (api.CreateSessionOptions)(&mut opts))?;
            let result = (|| -> Result<*mut c_void, String> {
                check_ort_status(api, (api.SetSessionGraphOptimizationLevel)(opts, ORT_ENABLE_ALL))?;
                check_ort_status(api, (api.SetIntraOpNumThreads)(opts, 4))?;
                let mut session: *mut c_void = std::ptr::null_mut();
                check_ort_status(
                    api,
                    (api.CreateSessionFromArray)(
                        env,
                        model_bytes.as_ptr() as *const c_void,
                        model_bytes.len(),
                        opts,
                        &mut session,
                    ),
                )?;
                Ok(session)
            })();
            (api.ReleaseSessionOptions)(opts);
            let session = match result {
                Ok(session) => session,
                Err(err) => {
                    (api.ReleaseEnv)(env);
                    return Err(err);
                }
            };
            let mut input_count: usize = 0;
            let mut output_count: usize = 0;
            if let Err(err) = check_ort_status(
                api,
                (api.SessionGetInputCount)(session, &mut input_count),
            ) {
                (api.ReleaseSession)(session);
                (api.ReleaseEnv)(env);
                return Err(err);
            }
            if let Err(err) = check_ort_status(
                api,
                (api.SessionGetOutputCount)(session, &mut output_count),
            ) {
                (api.ReleaseSession)(session);
                (api.ReleaseEnv)(env);
                return Err(err);
            }
            let mut allocator: *mut c_void = std::ptr::null_mut();
            if let Err(err) = check_ort_status(
                api,
                (api.GetAllocatorWithDefaultOptions)(&mut allocator),
            ) {
                (api.ReleaseSession)(session);
                (api.ReleaseEnv)(env);
                return Err(err);
            }
            let read_name = |getter: unsafe extern "system" fn(
                *const c_void,
                usize,
                *mut c_void,
                *mut *mut c_char,
            ) -> *mut c_void,
                               index: usize|
             -> Result<CString, String> {
                let mut ptr: *mut c_char = std::ptr::null_mut();
                check_ort_status(api, getter(session, index, allocator, &mut ptr))?;
                if ptr.is_null() {
                    return Err("ONNX 输入输出名称缺失".to_string());
                }
                let name = CStr::from_ptr(ptr).to_string_lossy().into_owned();
                (api.AllocatorFree)(allocator, ptr as *mut c_void);
                CString::new(name).map_err(|_| "ONNX 输入输出名称非法".to_string())
            };
            let mut input_names = Vec::with_capacity(input_count);
            for i in 0..input_count {
                match read_name(api.SessionGetInputName, i) {
                    Ok(name) => input_names.push(name),
                    Err(err) => {
                        (api.ReleaseSession)(session);
                        (api.ReleaseEnv)(env);
                        return Err(err);
                    }
                }
            }
            let mut output_names = Vec::with_capacity(output_count);
            for i in 0..output_count {
                match read_name(api.SessionGetOutputName, i) {
                    Ok(name) => output_names.push(name),
                    Err(err) => {
                        (api.ReleaseSession)(session);
                        (api.ReleaseEnv)(env);
                        return Err(err);
                    }
                }
            }
            Ok(Self {
                api,
                env,
                session,
                input_names,
                output_names,
            })
        }
    }

    fn run(
        &mut self,
        mut inputs: Vec<(Vec<u8>, Vec<i64>, i32)>,
    ) -> Result<(Vec<u8>, Vec<i64>, i32), String> {
        let api = self.api;
        if inputs.len() != self.input_names.len() {
            let names: Vec<String> = self
                .input_names
                .iter()
                .map(|name| name.to_string_lossy().into_owned())
                .collect();
            return Err(format!(
                "模型输入数量不匹配：期望 {} ({:?}) 实际 {}",
                self.input_names.len(),
                names,
                inputs.len()
            ));
        }
        unsafe {
            let mut mem_info: *mut c_void = std::ptr::null_mut();
            check_ort_status(
                api,
                (api.CreateCpuMemoryInfo)(ORT_DEVICE_ALLOCATOR, ORT_MEM_TYPE_DEFAULT, &mut mem_info),
            )?;
            let mut input_values: Vec<*mut c_void> = Vec::with_capacity(inputs.len());
            let mut create_result: Result<(), String> = Ok(());
            for (data, input_dims, elem_type) in inputs.iter_mut() {
                let mut value: *mut c_void = std::ptr::null_mut();
                let status = (api.CreateTensorWithDataAsOrtValue)(
                    mem_info,
                    data.as_mut_ptr() as *mut c_void,
                    data.len(),
                    input_dims.as_ptr(),
                    input_dims.len(),
                    *elem_type,
                    &mut value,
                );
                if let Err(err) = check_ort_status(api, status) {
                    create_result = Err(err);
                    break;
                }
                input_values.push(value);
            }
            if let Err(err) = create_result {
                for value in input_values {
                    (api.ReleaseValue)(value);
                }
                (api.ReleaseMemoryInfo)(mem_info);
                return Err(err);
            }
            let input_name_ptrs: Vec<*const c_char> = self
                .input_names
                .iter()
                .map(|name| name.as_ptr())
                .collect();
            let output_name_ptrs: Vec<*const c_char> = self
                .output_names
                .iter()
                .map(|name| name.as_ptr())
                .collect();
            let mut outputs: Vec<*mut c_void> =
                vec![std::ptr::null_mut(); self.output_names.len()];
            let status = (api.Run)(
                self.session,
                std::ptr::null(),
                input_name_ptrs.as_ptr(),
                input_values.as_ptr() as *const *const c_void,
                input_values.len(),
                output_name_ptrs.as_ptr(),
                outputs.len(),
                outputs.as_mut_ptr(),
            );
            let run_result = check_ort_status(api, status);
            for value in &input_values {
                (api.ReleaseValue)(*value);
            }
            (api.ReleaseMemoryInfo)(mem_info);
            run_result?;
            let output_value = outputs.first().copied().unwrap_or(std::ptr::null_mut());
            if output_value.is_null() {
                return Err("模型未返回输出".to_string());
            }
            let read_result = (|| -> Result<(Vec<u8>, Vec<i64>, i32), String> {
                let mut type_info: *mut c_void = std::ptr::null_mut();
                check_ort_status(api, (api.GetTensorTypeAndShape)(output_value, &mut type_info))?;
                let info = (|| -> Result<(Vec<i64>, i32), String> {
                    let mut count: usize = 0;
                    check_ort_status(api, (api.GetDimensionsCount)(type_info, &mut count))?;
                    let mut out_dims = vec![0i64; count];
                    check_ort_status(
                        api,
                        (api.GetDimensions)(type_info, out_dims.as_mut_ptr(), count),
                    )?;
                    let mut elem: i32 = 0;
                    check_ort_status(api, (api.GetTensorElementType)(type_info, &mut elem))?;
                    Ok((out_dims, elem))
                })();
                (api.ReleaseTensorTypeAndShapeInfo)(type_info);
                let (out_dims, out_elem) = info?;
                let mut raw: *mut c_void = std::ptr::null_mut();
                check_ort_status(api, (api.GetTensorMutableData)(output_value, &mut raw))?;
                if raw.is_null() {
                    return Err("模型输出数据为空".to_string());
                }
                let elements = out_dims
                    .iter()
                    .try_fold(1usize, |acc, dim| {
                        if *dim > 0 {
                            acc.checked_mul(*dim as usize)
                        } else {
                            Some(acc)
                        }
                    })
                    .ok_or_else(|| "模型输出尺寸无效".to_string())?;
                let bytes_per = if out_elem == ORT_TENSOR_FLOAT {
                    4
                } else if out_elem == ORT_TENSOR_UINT8 {
                    1
                } else {
                    return Err(format!("不支持的模型输出类型：{}", out_elem));
                };
                let mut data = vec![0u8; elements * bytes_per];
                std::ptr::copy_nonoverlapping(raw as *const u8, data.as_mut_ptr(), data.len());
                Ok((data, out_dims, out_elem))
            })();
            (api.ReleaseValue)(output_value);
            read_result
        }
    }
}

static SESSION_CACHE: OnceLock<Mutex<HashMap<String, Arc<Mutex<OrtSession>>>>> = OnceLock::new();

fn session_for(model_path: &Path) -> Result<Arc<Mutex<OrtSession>>, String> {
    let cache = SESSION_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = model_path.to_string_lossy().to_string();
    let mut guard = cache
        .lock()
        .map_err(|_| "模型缓存不可用".to_string())?;
    if let Some(session) = guard.get(&key) {
        return Ok(Arc::clone(session));
    }
    let session = OrtSession::load(model_path)?;
    let wrapped = Arc::new(Mutex::new(session));
    guard.insert(key, Arc::clone(&wrapped));
    Ok(wrapped)
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmissionInpaintBox {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmissionInpaintRequest {
    pub width: u32,
    pub height: u32,
    pub rgba_base64: String,
    pub boxes: Vec<SubmissionInpaintBox>,
    pub engine: String,
    pub dilate: Option<u32>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InpaintEngineInfo {
    pub id: String,
    pub label: String,
    pub description: String,
    pub available: bool,
    pub model_size_mb: Option<f64>,
}

fn inpaint_model_dir(app: &tauri::AppHandle) -> PathBuf {
    app.path()
        .app_data_dir()
        .unwrap_or_default()
        .join("models")
        .join("inpaint")
}

fn inpaint_resource_model_dir(app: &tauri::AppHandle) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(path) = app.path().resolve("resources/inpaint", tauri::path::BaseDirectory::Resource) {
        candidates.push(path);
    }
    if let Ok(path) = app.path().resolve("inpaint", tauri::path::BaseDirectory::Resource) {
        candidates.push(path);
    }
    if cfg!(debug_assertions) {
        candidates.push(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("resources")
                .join("inpaint"),
        );
    }
    candidates.into_iter().find(|dir| {
        dir.is_dir()
            && (dir.join("migan_pipeline_v2.onnx").is_file()
                || dir.join("lama_512_int8.onnx").is_file()
                || dir.join("lama_fp32.onnx").is_file())
    })
}

fn resolve_inpaint_model_path(app: &tauri::AppHandle, file_name: &str) -> Option<PathBuf> {
    let user_path = inpaint_model_dir(app).join(file_name);
    if user_path.is_file() {
        return Some(user_path);
    }
    let resource_dir = inpaint_resource_model_dir(app)?;
    let bundled = resource_dir.join(file_name);
    bundled.is_file().then_some(bundled)
}

fn engine_model_file(engine: &str) -> Option<&'static str> {
    match engine {
        "migan" => Some("migan_pipeline_v2.onnx"),
        "lama" => Some("lama_fp32.onnx"),
        "lama_int8" => Some("lama_512_int8.onnx"),
        _ => None,
    }
}

fn model_expected_hash(file_name: &str) -> Option<&'static str> {
    match file_name {
        "migan_pipeline_v2.onnx" => {
            Some("6f1f3530a1a2324b19752018ce756088b07973cda8d7d890034ace5c8a48c40b")
        }
        "lama_fp32.onnx" => {
            Some("c4dadf60a359ceb3ec7c4c8eeaa222fa41098b227738cc0d3f9dce4b8ad8a3c7")
        }
        "lama_512_int8.onnx" => {
            Some("cab19978adc306622fe37ef60d4a52103b99c98141d499c2a2366a7ed1255dbe")
        }
        _ => None,
    }
}

fn install_model_reader<R: Read>(
    mut reader: R,
    model_dir: &Path,
    file_name: &str,
    expected_hash: &str,
) -> Result<String, String> {
    fs::create_dir_all(model_dir).map_err(|err| format!("创建模型目录失败: {}", err))?;
    let target = model_dir.join(file_name);
    let temp = model_dir.join(format!("{}.importing", file_name));
    let mut output = fs::File::create(&temp).map_err(|err| format!("创建临时模型文件失败: {}", err))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 1024 * 128];
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|err| format!("读取模型失败: {}", err))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        std::io::Write::write_all(&mut output, &buffer[..read])
            .map_err(|err| format!("写入模型失败: {}", err))?;
    }
    drop(output);
    let digest = hasher.finalize();
    let actual_hash: String = digest.iter().map(|byte| format!("{:02x}", byte)).collect();
    if actual_hash != expected_hash {
        let _ = fs::remove_file(&temp);
        return Err(format!(
            "模型文件校验失败：{} 不是受支持的版本（SHA-256 不匹配）",
            file_name
        ));
    }
    if target.exists() {
        let _ = fs::remove_file(&target);
    }
    fs::rename(&temp, &target).map_err(|err| {
        let _ = fs::remove_file(&temp);
        format!("保存模型失败: {}", err)
    })?;
    if let Some(cache) = SESSION_CACHE.get() {
        if let Ok(mut guard) = cache.lock() {
            guard.remove(&target.to_string_lossy().to_string());
        }
    }
    Ok(file_name.to_string())
}

#[tauri::command(async)]
pub fn submission_import_inpaint_models(
    app: tauri::AppHandle,
    paths: Vec<String>,
) -> ApiResponse<Vec<String>> {
    let model_dir = inpaint_model_dir(&app);
    if paths.is_empty() {
        return ApiResponse::error("请选择要导入的模型文件");
    }
    let mut imported = Vec::new();
    for raw_path in paths {
        let path = PathBuf::from(raw_path.trim());
        if !path.is_file() {
            return ApiResponse::error(format!("模型文件不存在：{}", path.display()));
        }
        let ext = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let result = if ext == "zip" {
            (|| -> Result<(), String> {
                let file = fs::File::open(&path).map_err(|err| format!("打开压缩包失败: {}", err))?;
                let mut archive = zip::ZipArchive::new(file)
                    .map_err(|err| format!("读取压缩包失败: {}", err))?;
                let mut found = 0usize;
                for index in 0..archive.len() {
                    let mut entry = archive
                        .by_index(index)
                        .map_err(|err| format!("读取压缩包条目失败: {}", err))?;
                    if entry.is_dir() {
                        continue;
                    }
                    let file_name = Path::new(entry.name())
                        .file_name()
                        .and_then(|value| value.to_str())
                        .unwrap_or_default()
                        .to_string();
                    let Some(expected) = model_expected_hash(&file_name) else {
                        continue;
                    };
                    let installed = install_model_reader(&mut entry, &model_dir, &file_name, expected)?;
                    imported.push(installed);
                    found += 1;
                }
                if found == 0 {
                    return Err(format!("压缩包内未找到受支持的去字模型：{}", path.display()));
                }
                Ok(())
            })()
        } else {
            let file_name = path
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or_default()
                .to_string();
            match model_expected_hash(&file_name) {
                Some(expected) => fs::File::open(&path)
                    .map_err(|err| format!("打开模型文件失败: {}", err))
                    .and_then(|file| install_model_reader(file, &model_dir, &file_name, expected))
                    .map(|name| imported.push(name)),
                None => Err(format!(
                    "不支持的模型文件名：{}（支持 migan_pipeline_v2.onnx / lama_fp32.onnx / lama_512_int8.onnx 或包含它们的 zip）",
                    file_name
                )),
            }
        };
        if let Err(err) = result {
            return ApiResponse::error(err);
        }
    }
    imported.sort();
    imported.dedup();
    ApiResponse::success(imported)
}

#[tauri::command(async)]
pub fn submission_inpaint_engines(app: tauri::AppHandle) -> ApiResponse<Vec<InpaintEngineInfo>> {
    let mut engines = Vec::new();
    for (id, label, desc) in [
        ("migan", "MI-GAN（轻量模型）", "约 27MB，适合快速尝试，细节中等"),
        ("lama", "LaMa FP32（效果优先）", "约 198MB，艺术字/复杂背景效果更好"),
        ("lama_int8", "LaMa INT8（轻量量化）", "约 59MB，速度较快，可能有轻微质量损失"),
    ] {
        let file = engine_model_file(id).unwrap_or_default();
        let path = resolve_inpaint_model_path(&app, file);
        let size = path
            .as_ref()
            .and_then(|item| fs::metadata(item).ok())
            .filter(|meta| meta.is_file())
            .map(|meta| meta.len());
        engines.push(InpaintEngineInfo {
            id: id.to_string(),
            label: label.to_string(),
            description: desc.to_string(),
            available: size.map(|len| len > 0).unwrap_or(false),
            model_size_mb: size.map(|len| (len as f64 / 1024.0 / 1024.0 * 10.0).round() / 10.0),
        });
    }
    ApiResponse::success(engines)
}

fn normalize_boxes(boxes: &[SubmissionInpaintBox]) -> Vec<(f64, f64, f64, f64)> {
    boxes
        .iter()
        .filter_map(|item| {
            let x0 = item.x.min(item.x + item.width).clamp(0.0, 1.0);
            let x1 = item.x.max(item.x + item.width).clamp(0.0, 1.0);
            let y0 = item.y.min(item.y + item.height).clamp(0.0, 1.0);
            let y1 = item.y.max(item.y + item.height).clamp(0.0, 1.0);
            if x1 <= x0 || y1 <= y0 {
                None
            } else {
                Some((x0, y0, x1, y1))
            }
        })
        .collect()
}

fn build_mask(
    width: usize,
    height: usize,
    boxes: &[(f64, f64, f64, f64)],
    dilate: usize,
) -> Vec<bool> {
    let mut mask = vec![false; width * height];
    for &(x0, y0, x1, y1) in boxes {
        let px0 = ((x0 * width as f64).floor() as isize - dilate as isize).max(0) as usize;
        let py0 = ((y0 * height as f64).floor() as isize - dilate as isize).max(0) as usize;
        let px1 = ((x1 * width as f64).ceil() as isize + dilate as isize)
            .min(width as isize) as usize;
        let py1 = ((y1 * height as f64).ceil() as isize + dilate as isize)
            .min(height as isize) as usize;
        for y in py0..py1 {
            let row = y * width;
            for x in px0..px1 {
                mask[row + x] = true;
            }
        }
    }
    mask
}

fn mask_bounds(mask: &[bool], width: usize, height: usize) -> Option<(usize, usize, usize, usize)> {
    let mut min_x = width;
    let mut min_y = height;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    let mut any = false;
    for y in 0..height {
        let row = y * width;
        for x in 0..width {
            if mask[row + x] {
                any = true;
                if x < min_x {
                    min_x = x;
                }
                if x > max_x {
                    max_x = x;
                }
                if y < min_y {
                    min_y = y;
                }
                if y > max_y {
                    max_y = y;
                }
            }
        }
    }
    if any {
        Some((min_x, min_y, max_x + 1, max_y + 1))
    } else {
        None
    }
}

fn sample_rgba_bilinear(
    rgba: &[u8],
    width: usize,
    height: usize,
    x: f64,
    y: f64,
) -> [f64; 3] {
    let cx = x.clamp(0.0, (width - 1) as f64);
    let cy = y.clamp(0.0, (height - 1) as f64);
    let x0 = cx.floor() as usize;
    let y0 = cy.floor() as usize;
    let x1 = (x0 + 1).min(width - 1);
    let y1 = (y0 + 1).min(height - 1);
    let fx = cx - x0 as f64;
    let fy = cy - y0 as f64;
    let mut out = [0.0f64; 3];
    for channel in 0..3 {
        let p00 = rgba[(y0 * width + x0) * 4 + channel] as f64;
        let p10 = rgba[(y0 * width + x1) * 4 + channel] as f64;
        let p01 = rgba[(y1 * width + x0) * 4 + channel] as f64;
        let p11 = rgba[(y1 * width + x1) * 4 + channel] as f64;
        let top = p00 + (p10 - p00) * fx;
        let bottom = p01 + (p11 - p01) * fx;
        out[channel] = top + (bottom - top) * fy;
    }
    out
}

/// 把用户框选区域（含周边上下文）映射到 512×512 模型输入的正方形 ROI。
struct RoiTransform {
    x0: f64,
    y0: f64,
    side: f64,
}

impl RoiTransform {
    fn from_boxes(
        width: usize,
        height: usize,
        boxes: &[(f64, f64, f64, f64)],
        dilate: usize,
    ) -> Self {
        let mut min_x = width as f64;
        let mut min_y = height as f64;
        let mut max_x = 0.0f64;
        let mut max_y = 0.0f64;
        for &(x0, y0, x1, y1) in boxes {
            min_x = min_x.min(x0 * width as f64);
            min_y = min_y.min(y0 * height as f64);
            max_x = max_x.max(x1 * width as f64);
            max_y = max_y.max(y1 * height as f64);
        }
        if max_x <= min_x || max_y <= min_y {
            return Self {
                x0: 0.0,
                y0: 0.0,
                side: width.max(height) as f64,
            };
        }
        let margin = ((max_x - min_x).max(max_y - min_y) * 0.18).max(dilate as f64 * 3.0).max(24.0);
        let x0 = min_x - margin;
        let y0 = min_y - margin;
        let x1 = max_x + margin;
        let y1 = max_y + margin;
        let side = (x1 - x0).max(y1 - y0).max(64.0);
        let cx = (x0 + x1) / 2.0;
        let cy = (y0 + y1) / 2.0;
        let mut rx0 = cx - side / 2.0;
        let mut ry0 = cy - side / 2.0;
        if side <= width as f64 {
            rx0 = rx0.clamp(0.0, width as f64 - side);
        } else {
            rx0 = (width as f64 - side) / 2.0;
        }
        if side <= height as f64 {
            ry0 = ry0.clamp(0.0, height as f64 - side);
        } else {
            ry0 = (height as f64 - side) / 2.0;
        }
        Self {
            x0: rx0,
            y0: ry0,
            side,
        }
    }

    fn to_model_continuous(&self, x: f64, y: f64, target: usize) -> (f64, f64) {
        (
            (x - self.x0) * target as f64 / self.side,
            (y - self.y0) * target as f64 / self.side,
        )
    }

    fn from_model_pixel_center(&self, cx: usize, cy: usize, target: usize) -> (f64, f64) {
        let sx = self.x0 + (cx as f64 + 0.5) * self.side / target as f64 - 0.5;
        let sy = self.y0 + (cy as f64 + 0.5) * self.side / target as f64 - 0.5;
        (sx, sy)
    }

    fn source_pixel_to_model_index(&self, x: usize, y: usize, target: usize) -> (f64, f64) {
        let sx = (x as f64 + 0.5 - self.x0) * target as f64 / self.side - 0.5;
        let sy = (y as f64 + 0.5 - self.y0) * target as f64 / self.side - 0.5;
        (sx, sy)
    }
}

fn build_model_mask(
    roi: &RoiTransform,
    target: usize,
    width: usize,
    height: usize,
    boxes: &[(f64, f64, f64, f64)],
    dilate: usize,
) -> Vec<bool> {
    let mut mask = vec![false; target * target];
    for &(x0, y0, x1, y1) in boxes {
        let px0 = x0 * width as f64 - dilate as f64;
        let py0 = y0 * height as f64 - dilate as f64;
        let px1 = x1 * width as f64 + dilate as f64;
        let py1 = y1 * height as f64 + dilate as f64;
        let (mx0, my0) = roi.to_model_continuous(px0, py0, target);
        let (mx1, my1) = roi.to_model_continuous(px1, py1, target);
        let ix0 = mx0.floor().max(0.0) as usize;
        let iy0 = my0.floor().max(0.0) as usize;
        let ix1 = (mx1.ceil().min(target as f64)) as usize;
        let iy1 = (my1.ceil().min(target as f64)) as usize;
        for y in iy0..iy1.min(target) {
            let row = y * target;
            for x in ix0..ix1.min(target) {
                mask[row + x] = true;
            }
        }
    }
    mask
}

fn build_lama_input(
    rgba: &[u8],
    width: usize,
    height: usize,
    roi: &RoiTransform,
    mask: &[bool],
    target: usize,
) -> Vec<u8> {
    let plane = target * target;
    let mut data = vec![0f32; 4 * plane];
    for cy in 0..target {
        for cx in 0..target {
            let (sx, sy) = roi.from_model_pixel_center(cx, cy, target);
            let rgb = sample_rgba_bilinear(rgba, width, height, sx, sy);
            let idx = cy * target + cx;
            let masked = mask[idx];
            data[idx] = if masked { 0.0 } else { (rgb[0] / 255.0) as f32 };
            data[plane + idx] = if masked { 0.0 } else { (rgb[1] / 255.0) as f32 };
            data[2 * plane + idx] = if masked { 0.0 } else { (rgb[2] / 255.0) as f32 };
            data[3 * plane + idx] = if masked { 1.0 } else { 0.0 };
        }
    }
    let mut bytes = Vec::with_capacity(data.len() * 4);
    for value in data {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

fn build_lama_two_inputs(
    rgba: &[u8],
    width: usize,
    height: usize,
    roi: &RoiTransform,
    mask: &[bool],
    target: usize,
) -> (Vec<u8>, Vec<u8>) {
    let plane = target * target;
    let mut image = vec![0f32; 3 * plane];
    let mut out_mask = vec![0f32; plane];
    for cy in 0..target {
        for cx in 0..target {
            let (sx, sy) = roi.from_model_pixel_center(cx, cy, target);
            let rgb = sample_rgba_bilinear(rgba, width, height, sx, sy);
            let idx = cy * target + cx;
            let masked = mask[idx];
            image[idx] = (rgb[0] / 255.0) as f32;
            image[plane + idx] = (rgb[1] / 255.0) as f32;
            image[2 * plane + idx] = (rgb[2] / 255.0) as f32;
            out_mask[idx] = if masked { 1.0 } else { 0.0 };
        }
    }
    let mut image_bytes = Vec::with_capacity(image.len() * 4);
    for value in image {
        image_bytes.extend_from_slice(&value.to_le_bytes());
    }
    let mut mask_bytes = Vec::with_capacity(out_mask.len() * 4);
    for value in out_mask {
        mask_bytes.extend_from_slice(&value.to_le_bytes());
    }
    (image_bytes, mask_bytes)
}

fn build_migan_inputs(
    rgba: &[u8],
    width: usize,
    height: usize,
    roi: &RoiTransform,
    mask: &[bool],
    target: usize,
) -> (Vec<u8>, Vec<u8>) {
    let plane = target * target;
    let mut image = vec![0u8; 3 * plane];
    let mut out_mask = vec![255u8; plane];
    for cy in 0..target {
        for cx in 0..target {
            let (sx, sy) = roi.from_model_pixel_center(cx, cy, target);
            let rgb = sample_rgba_bilinear(rgba, width, height, sx, sy);
            let idx = cy * target + cx;
            image[idx] = rgb[0].round().clamp(0.0, 255.0) as u8;
            image[plane + idx] = rgb[1].round().clamp(0.0, 255.0) as u8;
            image[2 * plane + idx] = rgb[2].round().clamp(0.0, 255.0) as u8;
            out_mask[idx] = if mask[idx] { 0 } else { 255 };
        }
    }
    (image, out_mask)
}

fn composite_model_output(
    original: &[u8],
    width: usize,
    height: usize,
    mask: &[bool],
    roi: &RoiTransform,
    target: usize,
    output: &[u8],
    output_elem: i32,
    output_scale: f64,
) -> Vec<u8> {
    let mut result = original.to_vec();
    let plane = target * target;
    let read_channel = |channel: usize, x: usize, y: usize| -> f64 {
        let idx = channel * plane + y * target + x;
        if output_elem == ORT_TENSOR_FLOAT {
            let offset = idx * 4;
            let raw = [
                output[offset],
                output[offset + 1],
                output[offset + 2],
                output[offset + 3],
            ];
            f32::from_le_bytes(raw) as f64
        } else {
            output[idx] as f64
        }
    };
    let Some((min_x, min_y, max_x, max_y)) = mask_bounds(mask, width, height) else {
        return result;
    };
    for y in min_y..max_y {
        let (_, sy) = roi.source_pixel_to_model_index(0, y, target);
        let sy = sy.clamp(0.0, (target - 1) as f64);
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(target - 1);
        let wy = sy - y0 as f64;
        for x in min_x..max_x {
            if !mask[y * width + x] {
                continue;
            }
            let (sx, _) = roi.source_pixel_to_model_index(x, y, target);
            let sx = sx.clamp(0.0, (target - 1) as f64);
            let x0 = sx.floor() as usize;
            let x1 = (x0 + 1).min(target - 1);
            let wx = sx - x0 as f64;
            let base = (y * width + x) * 4;
            for channel in 0..3 {
                let v00 = read_channel(channel, x0, y0);
                let v10 = read_channel(channel, x1, y0);
                let v01 = read_channel(channel, x0, y1);
                let v11 = read_channel(channel, x1, y1);
                let top = v00 + (v10 - v00) * wx;
                let bottom = v01 + (v11 - v01) * wx;
                let mut value = top + (bottom - top) * wy;
                if output_elem == ORT_TENSOR_FLOAT {
                    value *= output_scale;
                }
                result[base + channel] = value.round().clamp(0.0, 255.0) as u8;
            }
            result[base + 3] = 255;
        }
    }
    result
}

fn run_onnx_inpaint(
    model_path: &Path,
    engine: &str,
    rgba: &[u8],
    width: usize,
    height: usize,
    boxes: &[(f64, f64, f64, f64)],
    mask: &[bool],
    dilate: usize,
) -> Result<Vec<u8>, String> {
    let target = INPAINT_MODEL_SIZE;
    let roi = RoiTransform::from_boxes(width, height, boxes, dilate);
    let model_mask = build_model_mask(&roi, target, width, height, boxes, dilate);
    let session = session_for(model_path)?;
    let mut session = session
        .lock()
        .map_err(|_| "模型会话不可用".to_string())?;
    let inputs = if engine == "migan" {
        let (image, mask_u8) =
            build_migan_inputs(rgba, width, height, &roi, &model_mask, target);
        let image_dims = vec![1, 3, target as i64, target as i64];
        let mask_dims = vec![1, 1, target as i64, target as i64];
        vec![
            (image, image_dims, ORT_TENSOR_UINT8),
            (mask_u8, mask_dims, ORT_TENSOR_UINT8),
        ]
    } else if engine == "lama" {
        let (image, mask_f32) =
            build_lama_two_inputs(rgba, width, height, &roi, &model_mask, target);
        vec![
            (
                image,
                vec![1, 3, target as i64, target as i64],
                ORT_TENSOR_FLOAT,
            ),
            (
                mask_f32,
                vec![1, 1, target as i64, target as i64],
                ORT_TENSOR_FLOAT,
            ),
        ]
    } else {
        let input = build_lama_input(rgba, width, height, &roi, &model_mask, target);
        vec![(
            input,
            vec![1, 4, target as i64, target as i64],
            ORT_TENSOR_FLOAT,
        )]
    };
    let (output, out_dims, out_elem) = session.run(inputs)?;
    let expected_dims = [1i64, 3, target as i64, target as i64];
    if out_dims.len() != 4 || out_dims != expected_dims {
        return Err(format!(
            "模型输出尺寸不符合预期：{:?}，期望 {:?}",
            out_dims, expected_dims
        ));
    }
    let output_scale = if out_elem == ORT_TENSOR_FLOAT {
        if engine == "lama" {
            1.0
        } else {
            255.0
        }
    } else {
        1.0
    };
    Ok(composite_model_output(
        rgba, width, height, mask, &roi, target, &output, out_elem, output_scale,
    ))
}

fn inpaint_image_blocking(
    model_path: &Path,
    engine: &str,
    request: SubmissionInpaintRequest,
) -> Result<String, String> {
    let width = request.width as usize;
    let height = request.height as usize;
    if width == 0 || height == 0 || width > 8192 || height > 8192 {
        return Err("图片尺寸无效".to_string());
    }
    let boxes = normalize_boxes(&request.boxes);
    if boxes.is_empty() {
        return Err("请先在封面上框选要移除的文字区域".to_string());
    }
    let rgba = STANDARD
        .decode(request.rgba_base64.trim())
        .map_err(|err| format!("图片数据解码失败: {}", err))?;
    if rgba.len() != width * height * 4 {
        return Err("图片数据长度与尺寸不匹配".to_string());
    }
    let default_dilate = ((width.min(height) as f64) * 0.006).round().max(4.0) as usize;
    let dilate = request.dilate.map(|v| v as usize).unwrap_or(default_dilate);
    let mask = build_mask(width, height, &boxes, dilate);
    let result = run_onnx_inpaint(
        model_path, engine, &rgba, width, height, &boxes, &mask, dilate,
    )?;
    Ok(STANDARD.encode(result))
}

#[tauri::command]
pub async fn submission_inpaint_image(
    app: tauri::AppHandle,
    request: SubmissionInpaintRequest,
) -> Result<ApiResponse<String>, String> {
    let engine = request.engine.trim().to_lowercase();
    if engine.is_empty() {
        return Ok(ApiResponse::error("请选择修复引擎"));
    }
    let file = match engine_model_file(&engine) {
        Some(file) => file,
        None => return Ok(ApiResponse::error(format!("不支持的修复引擎：{}", request.engine))),
    };
    let model_path = match resolve_inpaint_model_path(&app, file) {
        Some(path) => path,
        None => {
            return Ok(ApiResponse::error(format!(
                "模型文件未安装：{}，请先下载并导入对应模型",
                file
            )))
        }
    };
    let result = tauri::async_runtime::spawn_blocking(move || {
        inpaint_image_blocking(&model_path, &engine, request)
    })
    .await
    .map_err(|err| format!("修复任务执行失败: {}", err))?;
    Ok(match result {
        Ok(data) => ApiResponse::success(data),
        Err(err) => ApiResponse::error(err),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_mask_expands_and_clamps_boxes() {
        let mask = build_mask(
            10,
            10,
            &[(0.1, 0.1, 0.3, 0.3)],
            1,
        );
        assert!(mask[1 * 10 + 1]);
        assert!(mask[3 * 10 + 3]);
        assert!(mask[0]);
        assert!(!mask[6 * 10 + 6]);
    }

    #[test]
    fn onnx_engines_run_with_local_models() {
        let dir = std::env::var("BILICLIPFLOW_INPAINT_MODEL_DIR")
            .map(PathBuf::from)
            .ok()
            .or_else(|| {
                let home = std::env::var("HOME").ok()?;
                let path = PathBuf::from(home)
                    .join("Library/Application Support/com.tbw.biliclipflow/models/inpaint");
                path.is_dir().then_some(path)
            });
        let Some(dir) = dir else {
            return;
        };
        let width = 96usize;
        let height = 64usize;
        let mut rgba = vec![0u8; width * height * 4];
        for y in 0..height {
            for x in 0..width {
                let base = (y * width + x) * 4;
                let in_box = (30..66).contains(&x) && (20..44).contains(&y);
                rgba[base] = if in_box { 250 } else { (x * 2) as u8 };
                rgba[base + 1] = if in_box { 250 } else { (y * 3) as u8 };
                rgba[base + 2] = if in_box { 250 } else { 80 };
                rgba[base + 3] = 255;
            }
        }
        let boxes = vec![(30.0 / width as f64, 20.0 / height as f64, 66.0 / width as f64, 44.0 / height as f64)];
        let mask = build_mask(width, height, &boxes, 2);
        let mut outputs: Vec<(String, Vec<u8>)> = Vec::new();
        for (engine, file) in [
            ("migan", "migan_pipeline_v2.onnx"),
            ("lama", "lama_fp32.onnx"),
            ("lama_int8", "lama_512_int8.onnx"),
        ] {
            let path = dir.join(file);
            if !path.is_file() {
                continue;
            }
            let out = run_onnx_inpaint(
                &path, engine, &rgba, width, height, &boxes, &mask, 2,
            )
            .unwrap_or_else(|err| panic!("{} failed: {}", engine, err));
            assert_eq!(out.len(), rgba.len(), "{} output size", engine);
            let center = (32 * width + 48) * 4;
            assert_ne!(&out[center..center + 3], &[250, 250, 250], "{} should replace text pixels", engine);
            assert_ne!(&out[center..center + 3], &[255, 255, 255], "{} output should not saturate", engine);
            assert_ne!(&out[center..center + 3], &[0, 0, 0], "{} output should not be black", engine);
            outputs.push((engine.to_string(), out));
        }
        for i in 0..outputs.len() {
            for j in (i + 1)..outputs.len() {
                let diff: u64 = outputs[i]
                    .1
                    .iter()
                    .zip(outputs[j].1.iter())
                    .map(|(a, b)| (*a as i64 - *b as i64).unsigned_abs())
                    .sum();
                let mean = diff as f64 / outputs[i].1.len() as f64;
                assert!(
                    mean > 0.05,
                    "{} and {} outputs look identical (mean diff {})",
                    outputs[i].0,
                    outputs[j].0,
                    mean
                );
            }
        }
    }
}
