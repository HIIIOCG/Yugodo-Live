//! ONNX Runtime sessions (through `ort`, CPU only for now).

use std::path::Path;
use std::sync::OnceLock;

use ort::environment::Environment;
use ort::session::Session;
use ort::value::Tensor;

use crate::image_ops::Layout;

pub type Error = Box<dyn std::error::Error + Send + Sync>;
pub type Result<T> = std::result::Result<T, Error>;

/// Load the ONNX Runtime library from `dylib` and create the environment.
///
/// Nothing is downloaded: `dylib` must already be on disk.
///
/// Telemetry is switched off twice. Microsoft's official builds send trace
/// events to Microsoft over HTTPS by default (see `runtime/Privacy.md`), and
/// outgoing connections need the user's consent. `ORT_DISABLE_TELEMETRY=1`
/// must be set before the library initialises to stop the 1DS uploader and
/// its device identifier; `with_telemetry(false)` also calls
/// `DisableTelemetryEvents` (`ort` enables telemetry unless told otherwise).
///
/// ONNX Runtime allows one environment per process, so it is created on the
/// first call and shared afterwards (later calls ignore `dylib`).
pub fn init(dylib: &Path) -> Result<&'static Environment> {
    static ENVIRONMENT: OnceLock<Environment> = OnceLock::new();
    if let Some(environment) = ENVIRONMENT.get() {
        return Ok(environment);
    }
    disable_telemetry_variable();
    let builder = ort::init_from(dylib).map_err(|e| format!("loading {}: {e}", dylib.display()))?;
    let environment = builder
        .with_name("connect-body")
        .with_telemetry(false)
        .build()?;
    Ok(ENVIRONMENT.get_or_init(|| environment))
}

/// Set `ORT_DISABLE_TELEMETRY=1` for this process unless it already is.
fn disable_telemetry_variable() {
    if std::env::var_os("ORT_DISABLE_TELEMETRY").as_deref() == Some("1".as_ref()) {
        return;
    }
    // SAFETY: called before ONNX Runtime is loaded and before this crate
    // starts any thread; nothing else in the process reads or writes the
    // environment concurrently at this point.
    unsafe { std::env::set_var("ORT_DISABLE_TELEMETRY", "1") };
}

/// One output tensor: shape and values.
#[derive(Clone, Debug)]
pub struct Output {
    pub name: String,
    pub shape: Vec<i64>,
    pub data: Vec<f32>,
}

/// A loaded model with one image input.
pub struct Model {
    session: Session,
    input_name: String,
    /// Input shape with unknown (batch) dimensions set to 1.
    pub input_shape: Vec<i64>,
    pub layout: Layout,
    /// Square input side in pixels.
    pub input_size: usize,
    output_names: Vec<String>,
}

impl Model {
    pub fn load(environment: &Environment, path: &Path, threads: usize) -> Result<Self> {
        let session = Session::builder(environment)?
            .with_intra_threads(threads)
            .map_err(|e| e.to_string())?
            .commit_from_file(path)
            .map_err(|e| format!("loading {}: {e}", path.display()))?;
        let input = session.inputs().first().ok_or("model has no input")?;
        let shape = input
            .dtype()
            .tensor_shape()
            .ok_or("model input is not a tensor")?;
        let input_shape: Vec<i64> = shape.iter().map(|d| if *d < 1 { 1 } else { *d }).collect();
        let (layout, input_size) = match input_shape.as_slice() {
            [1, 3, h, w] if h == w => (Layout::Nchw, *h as usize),
            [1, h, w, 3] if h == w => (Layout::Nhwc, *h as usize),
            other => {
                return Err(format!("{}: unexpected input shape {other:?}", path.display()).into());
            }
        };
        Ok(Self {
            input_name: input.name().to_string(),
            output_names: session
                .outputs()
                .iter()
                .map(|o| o.name().to_string())
                .collect(),
            session,
            input_shape,
            layout,
            input_size,
        })
    }

    pub fn output_names(&self) -> &[String] {
        &self.output_names
    }

    /// Run on one input tensor laid out as [`Model::layout`].
    pub fn run(&mut self, data: Vec<f32>) -> Result<Vec<Output>> {
        let tensor = Tensor::from_array((self.input_shape.clone(), data))?;
        let outputs = self
            .session
            .run(ort::inputs![self.input_name.as_str() => tensor])?;
        let mut out = Vec::with_capacity(self.output_names.len());
        for name in &self.output_names {
            let (shape, data) = outputs[name.as_str()].try_extract_tensor::<f32>()?;
            out.push(Output {
                name: name.clone(),
                shape: shape.iter().copied().collect(),
                data: data.to_vec(),
            });
        }
        Ok(out)
    }
}

/// The output with exactly `len` values, or an error naming the model.
pub fn by_len<'a>(outputs: &'a [Output], len: usize, what: &str) -> Result<&'a Output> {
    let mut matches = outputs.iter().filter(|o| o.data.len() == len);
    let first = matches
        .next()
        .ok_or_else(|| format!("{what}: no output with {len} values"))?;
    if matches.next().is_some() {
        return Err(format!("{what}: several outputs with {len} values").into());
    }
    Ok(first)
}
