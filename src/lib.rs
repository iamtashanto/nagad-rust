//! Synchronous HTTP client for a merchant-operated payment bridge.
use reqwest::{blocking, redirect, Url};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Map, Value};
use std::{env, error, fmt, io::Read, time::Duration};

pub struct Client {
    base_url: String,
    token: String,
    http: blocking::Client,
}

#[derive(Debug)]
pub enum Error {
    Configuration,
    Request,
    InvalidResponse,
    Http { status: u16, code: String },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Configuration => write!(f, "invalid bridge configuration"),
            Self::Request => write!(f, "bridge request failed"),
            Self::InvalidResponse => write!(f, "invalid bridge response"),
            Self::Http { status, code } => write!(f, "payment bridge HTTP {status} ({code})"),
        }
    }
}

impl error::Error for Error {}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Checkout {
    pub payment_id: String,
    pub order_id: String,
    pub redirect_url: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Payment {
    pub payment_id: String,
    pub order_id: String,
    pub amount: String,
    pub currency: String,
    pub paid: bool,
    pub status: String,
    pub transaction_id: Option<String>,
}

impl Client {
    pub fn new(base_url: &str, token: &str, timeout: Duration) -> Result<Self, Error> {
        let parsed = Url::parse(base_url).map_err(|_| Error::Configuration)?;
        let local = parsed.scheme() == "http"
            && matches!(parsed.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        if (parsed.scheme() != "https" && !local)
            || parsed.host().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.query().is_some()
            || parsed.fragment().is_some()
            || timeout.is_zero()
            || !(32..=256).contains(&token.len())
            || !token.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(Error::Configuration);
        }
        let http = blocking::Client::builder()
            .timeout(timeout)
            .redirect(redirect::Policy::none())
            .build()
            .map_err(|_| Error::Configuration)?;
        Ok(Self {
            base_url: parsed.as_str().trim_end_matches('/').into(),
            token: token.into(),
            http,
        })
    }

    pub fn from_env() -> Result<Self, Error> {
        let url = env::var("NAGAD_BRIDGE_URL").map_err(|_| Error::Configuration)?;
        let token = env::var("NAGAD_BRIDGE_TOKEN").map_err(|_| Error::Configuration)?;
        Self::new(&url, &token, Duration::from_secs(30))
    }

    pub fn create(
        &self,
        order_id: &str,
        amount: &str,
        options: Map<String, Value>,
    ) -> Result<Checkout, Error> {
        let result: Checkout = self.post(
            "create",
            json!({ "orderId": order_id, "amount": amount, "options": options }),
        )?;
        if result.order_id != order_id
            || result.payment_id.is_empty()
            || result.redirect_url.is_empty()
        {
            return Err(Error::InvalidResponse);
        }
        Ok(result)
    }

    pub fn verify(&self, payment_id: &str) -> Result<Payment, Error> {
        self.payment("verify", payment_id)
    }

    pub fn reconcile(&self, payment_id: &str) -> Result<Payment, Error> {
        self.payment("reconcile", payment_id)
    }

    fn payment(&self, action: &str, payment_id: &str) -> Result<Payment, Error> {
        let result: Payment = self.post(action, json!({ "paymentId": payment_id }))?;
        if result.payment_id != payment_id
            || result.currency != "BDT"
            || result.order_id.is_empty()
            || result.amount.is_empty()
            || result.status.is_empty()
        {
            return Err(Error::InvalidResponse);
        }
        Ok(result)
    }

    fn post<T: DeserializeOwned>(&self, action: &str, body: Value) -> Result<T, Error> {
        let response = self
            .http
            .post(format!("{}/v1/payments/{action}", self.base_url))
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .map_err(|_| Error::Request)?;
        let status = response.status();
        let mut body = Vec::new();
        response
            .take(65537)
            .read_to_end(&mut body)
            .map_err(|_| Error::Request)?;
        if body.len() > 65536 {
            return Err(Error::InvalidResponse);
        }
        if !status.is_success() {
            let reply: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let code = reply["error"]
                .as_str()
                .filter(|c| {
                    !c.is_empty()
                        && c.len() <= 64
                        && c.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                })
                .unwrap_or("http_error");
            return Err(Error::Http {
                status: status.as_u16(),
                code: code.into(),
            });
        }
        serde_json::from_slice(&body).map_err(|_| Error::InvalidResponse)
    }
}
