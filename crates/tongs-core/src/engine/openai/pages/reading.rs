use bytes::Bytes;
use serde_json::json;
use tokio::time::Instant;

use super::{
    CacheFilesView, CacheView, Health, InputTokens, LmStudio, MetricsView, Models, OllamaModels,
    OllamaVersion, Page, PageError, Props, ReleaseAnswer, Show, SlotsView, Unreadable, get,
};
use crate::engine::ModelName;
use crate::engine::openai::error::ServerError;
use crate::engine::openai::status::{Bound, Remembered, Route};
use crate::engine::openai::transport::Transport;

pub(crate) struct Reading<'a> {
    transport: &'a Transport,
}

pub(crate) struct StatusCore {
    pub(crate) health: Result<Health, PageError>,
    pub(crate) props: Result<Props, PageError>,
    pub(crate) slots: Result<SlotsView, PageError>,
    pub(crate) metrics: Result<MetricsView, PageError>,
    pub(crate) cache: Result<CacheView, PageError>,
    pub(crate) cache_files: Result<CacheFilesView, PageError>,
}

fn absent() -> PageError {
    PageError::NotOffered {
        status: 404,
        error: Box::new(ServerError {
            kind: None,
            code: None,
            message: String::new(),
        }),
    }
}

async fn fetch_if_offered(
    transport: &Transport,
    remembered: &Remembered,
    route: Route,
    bound: Bound,
) -> Result<Vec<u8>, PageError> {
    if remembered.is_absent(route) {
        return Err(absent());
    }
    transport.fetch_page(route, None, bound).await
}

fn parse<P: Page>(fetched: Result<Vec<u8>, PageError>) -> Result<P, PageError> {
    let raw = fetched?;
    P::read(&raw).map_err(|why| PageError::Unreadable { why })
}

impl<'a> Reading<'a> {
    pub(crate) const fn new(transport: &'a Transport) -> Self {
        Self { transport }
    }

    fn short_bound(&self) -> Bound {
        let limit = self.transport.short().min(self.transport.first_byte());
        Bound::Until(Instant::now() + limit)
    }

    pub(crate) async fn connect<K, E>(
        &self,
        settle: impl FnOnce(Result<Models, PageError>) -> Result<K, E>,
    ) -> Result<(K, Result<Props, PageError>), E> {
        let models_fut = get::<Models>(self.transport, None, Bound::FirstByte);
        let props_fut = get::<Props>(self.transport, None, Bound::FirstByte);
        tokio::pin!(models_fut);
        tokio::pin!(props_fut);
        tokio::select! {
            biased;
            models = &mut models_fut => {
                let known = settle(models)?;
                Ok((known, props_fut.await))
            }
            props = &mut props_fut => {
                let known = settle(models_fut.await)?;
                Ok((known, props))
            }
        }
    }

    pub(crate) async fn ollama_ps(&self) -> Result<OllamaModels, PageError> {
        get::<OllamaModels>(self.transport, None, self.short_bound()).await
    }

    pub(crate) async fn lmstudio(&self) -> Result<LmStudio, PageError> {
        get::<LmStudio>(self.transport, None, self.short_bound()).await
    }

    pub(crate) async fn show(&self, model: &ModelName) -> Result<Show, PageError> {
        let asked = json!({ "model": model.as_str() });
        let body = serde_json::to_vec(&asked).map_err(|source| PageError::Unreadable {
            why: Unreadable::Body {
                what: format!("the model's name does not serialize ({source})"),
            },
        })?;
        get::<Show>(self.transport, Some(Bytes::from(body)), self.short_bound()).await
    }

    pub(crate) async fn input_tokens(&self, body: Bytes) -> Result<InputTokens, PageError> {
        get::<InputTokens>(self.transport, Some(body), Bound::Unbounded).await
    }

    pub(crate) async fn release(
        &self,
        body: Bytes,
        until: Instant,
    ) -> Result<ReleaseAnswer, PageError> {
        get::<ReleaseAnswer>(self.transport, Some(body), Bound::Until(until)).await
    }

    pub(crate) async fn status_core(&self, remembered: &Remembered) -> StatusCore {
        let bound = self.short_bound();
        let (health, props, slots, metrics, cache, cache_files) = tokio::join!(
            fetch_if_offered(self.transport, remembered, Health::ROUTE, bound),
            fetch_if_offered(self.transport, remembered, Props::ROUTE, bound),
            fetch_if_offered(self.transport, remembered, SlotsView::ROUTE, bound),
            fetch_if_offered(self.transport, remembered, MetricsView::ROUTE, bound),
            fetch_if_offered(self.transport, remembered, CacheView::ROUTE, bound),
            fetch_if_offered(self.transport, remembered, CacheFilesView::ROUTE, bound),
        );
        StatusCore {
            health: parse::<Health>(health),
            props: parse::<Props>(props),
            slots: parse::<SlotsView>(slots),
            metrics: parse::<MetricsView>(metrics),
            cache: parse::<CacheView>(cache),
            cache_files: parse::<CacheFilesView>(cache_files),
        }
    }

    pub(crate) async fn ollama_status(
        &self,
        remembered: &Remembered,
    ) -> (
        Result<OllamaVersion, PageError>,
        Option<Result<OllamaModels, PageError>>,
    ) {
        let bound = self.short_bound();
        let version = parse::<OllamaVersion>(
            fetch_if_offered(self.transport, remembered, OllamaVersion::ROUTE, bound).await,
        );
        let models = if version.is_ok() {
            Some(parse::<OllamaModels>(
                fetch_if_offered(self.transport, remembered, OllamaModels::ROUTE, bound).await,
            ))
        } else {
            None
        };
        (version, models)
    }
}
