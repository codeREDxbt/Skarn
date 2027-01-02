//! Shared boa binding helpers and attribute constants for the workflow facade.

use std::rc::Rc;

use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::{Attribute, PropertyDescriptor};
use boa_engine::{
    js_string, Context, JsError, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction,
};

use crate::WorkflowError;

use super::{Facade, FacadeHandle};

/// The eight globals a script may use, plus the identity slots an
/// `agent(...)` object carries.
pub(super) const FACADE_GLOBALS: [&str; 8] = [
    "agent", "phase", "world", "files", "git", "report", "artifact", "log",
];

/// Non-writable, non-enumerable, non-configurable: the facade cannot be
/// reassigned or deleted out from under the script.
const FACADE_ATTR: Attribute = Attribute::READONLY
    .union(Attribute::NON_ENUMERABLE)
    .union(Attribute::PERMANENT);

/// Method properties on facade objects may be read and shadowed locally, but
/// not enumerated.
pub(super) const METHOD_ATTR: Attribute = Attribute::WRITABLE
    .union(Attribute::NON_ENUMERABLE)
    .union(Attribute::CONFIGURABLE);

/// Hidden identity slots on the object returned by `agent()`.
pub(super) const IDENTITY_ATTR: Attribute = Attribute::READONLY
    .union(Attribute::NON_ENUMERABLE)
    .union(Attribute::PERMANENT);

pub(super) const AGENT_NAME_KEY: &str = "__wfAgentName";
pub(super) const AGENT_PERSONA_KEY: &str = "__wfAgentPersona";

type NativeFn = fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>;

pub(super) fn define_global(
    global: &JsObject,
    name: &str,
    value: JsValue,
    ctx: &mut Context,
) -> JsResult<()> {
    global
        .define_property_or_throw(
            JsString::from(name),
            PropertyDescriptor::builder()
                .value(value)
                .writable(FACADE_ATTR.writable())
                .enumerable(FACADE_ATTR.enumerable())
                .configurable(FACADE_ATTR.configurable()),
            ctx,
        )
        .map(|_| ())
}

pub(super) fn native(ctx: &mut Context, function: NativeFn, name: &str, length: usize) -> JsValue {
    FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(function))
        .name(JsString::from(name))
        .length(length)
        .build()
        .into()
}

pub(super) fn namespace(ctx: &mut Context, entries: &[(&str, JsValue)]) -> JsObject {
    let mut initializer = ObjectInitializer::new(ctx);
    for (name, value) in entries {
        initializer.property(JsString::from(*name), value.clone(), METHOD_ATTR);
    }
    initializer.build()
}

pub(super) fn facade_of(ctx: &Context) -> JsResult<Rc<Facade>> {
    ctx.get_data::<FacadeHandle>()
        .map(|handle| Rc::clone(&handle.0))
        .ok_or_else(|| js_error("workflow facade is not installed in this realm".to_owned()))
}

/// Run a facade body, turning a [`WorkflowError`] into a JS exception and
/// recording it as the run's fatal error.
pub(super) fn run_js<T>(
    facade: &Facade,
    body: impl FnOnce() -> Result<T, WorkflowError>,
) -> JsResult<T> {
    let result = if facade.host().is_cancelled() {
        Err(WorkflowError::Stopped)
    } else {
        body()
    };
    match result {
        Ok(value) => Ok(value),
        Err(error) => {
            let message = error.to_string();
            facade.fail(error);
            Err(js_error(message))
        }
    }
}

fn js_error(message: String) -> JsError {
    JsError::from(JsNativeError::typ().with_message(message))
}

pub(super) fn script_error(error: JsError) -> WorkflowError {
    WorkflowError::Script {
        message: error.to_string(),
    }
}

pub(super) fn require_string(
    args: &[JsValue],
    index: usize,
    what: &str,
) -> Result<String, WorkflowError> {
    match args.get(index) {
        Some(value) if !value.is_undefined() => value
            .as_string()
            .map(|text| text.to_std_string_escaped())
            .ok_or_else(|| WorkflowError::Script {
                message: format!("{what} must be a string"),
            }),
        _ => Err(WorkflowError::Script {
            message: format!("{what} is required"),
        }),
    }
}

pub(super) fn optional_string(
    args: &[JsValue],
    index: usize,
    what: &str,
) -> Result<Option<String>, WorkflowError> {
    match args.get(index) {
        Some(value) if !value.is_undefined() && !value.is_null() => value
            .as_string()
            .map(|text| Some(text.to_std_string_escaped()))
            .ok_or_else(|| WorkflowError::Script {
                message: format!("{what} must be a string"),
            }),
        _ => Ok(None),
    }
}

pub(super) fn optional_number(
    args: &[JsValue],
    index: usize,
    what: &str,
) -> Result<Option<f64>, WorkflowError> {
    match args.get(index) {
        Some(value) if !value.is_undefined() && !value.is_null() => value
            .as_number()
            .map(Some)
            .ok_or_else(|| WorkflowError::Script {
                message: format!("{what} must be a number"),
            }),
        _ => Ok(None),
    }
}

const MAX_STRING_ARRAY_LEN: usize = 1024;

pub(super) fn string_array(
    value: &JsValue,
    what: &str,
    ctx: &mut Context,
) -> Result<Vec<String>, WorkflowError> {
    let Some(object) = value.as_object().filter(JsObject::is_array) else {
        return Err(WorkflowError::Script {
            message: format!("{what} must be an array of strings"),
        });
    };
    let length = array_length(&object, ctx)?;
    if length > MAX_STRING_ARRAY_LEN {
        return Err(WorkflowError::LimitExceeded {
            what: what.to_owned(),
            limit: MAX_STRING_ARRAY_LEN,
        });
    }
    let mut out = Vec::with_capacity(length);
    for index in 0..length {
        let element = object
            .get(JsString::from(index.to_string()), ctx)
            .map_err(script_error)?;
        let text = element.as_string().ok_or_else(|| WorkflowError::Script {
            message: format!("{what}[{index}] must be a string"),
        })?;
        out.push(text.to_std_string_escaped());
    }
    Ok(out)
}

fn array_length(object: &JsObject, ctx: &mut Context) -> Result<usize, WorkflowError> {
    let value = object
        .get(js_string!("length"), ctx)
        .map_err(script_error)?;
    let length = value.as_number().ok_or_else(|| WorkflowError::Script {
        message: "array has no numeric length".to_owned(),
    })?;
    Ok(if length.is_finite() && length > 0.0 {
        length as usize
    } else {
        0
    })
}

pub(super) fn to_js<T: serde::Serialize>(
    value: &T,
    ctx: &mut Context,
) -> Result<JsValue, WorkflowError> {
    let json = serde_json::to_value(value).map_err(|error| WorkflowError::Script {
        message: format!("cannot serialize a host result: {error}"),
    })?;
    JsValue::from_json(&json, ctx).map_err(script_error)
}

pub(super) fn truncate(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        out.push('…');
    }
    out.replace(['\n', '\r'], " ")
}
