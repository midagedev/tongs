use std::time::Duration;

use bytes::Bytes;
use serde_json::json;
use tokio::time::Instant;

use super::{
    CacheFilesPage, CachePage, HealthPage, InputTokens, LmStudio, Models, Page, PageError, Props,
    Ps, Show, SlotsPage, Unreadable, VersionPage,
};
use crate::engine::ModelName;
use crate::engine::openai::error::{ServerError, ServerState};
use crate::engine::openai::status::{MetricsView, Remembered, Route, SHORT_BOUND};
use crate::engine::openai::transport::Transport;

pub(crate) struct Reading<'a> {
    transport: &'a Transport,
    remembered: Option<&'a Remembered>,
    deadline: Instant,
    models: Option<Result<Models, PageError>>,
    health: Option<Result<HealthPage, PageError>>,
    props: Option<Result<Props, PageError>>,
    slots: Option<Result<SlotsPage, PageError>>,
    metrics: Option<Result<MetricsView, PageError>>,
    cache: Option<Result<CachePage, PageError>>,
    cache_files: Option<Result<CacheFilesPage, PageError>>,
    ollama_version: Option<Result<VersionPage, PageError>>,
    ps: Option<Result<Ps, PageError>>,
    show: Option<Result<Show, PageError>>,
    lmstudio: Option<Result<LmStudio, PageError>>,
    input_tokens: Option<Result<InputTokens, PageError>>,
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

async fn fetch_raw(
    transport: &Transport,
    remembered: Option<&Remembered>,
    route: Route,
    body: Option<Bytes>,
    deadline: Option<Instant>,
) -> Result<Vec<u8>, PageError> {
    if remembered.is_some_and(|known| known.is_absent(route)) {
        return Err(absent());
    }
    transport.fetch_page(route, body, deadline).await
}

fn parse<P: Page>(fetched: Result<Vec<u8>, PageError>) -> Result<P, PageError> {
    let raw = fetched?;
    P::read(&raw).map_err(|why| PageError::Unreadable { why })
}

fn models_fatal(result: &Result<Models, PageError>, allow_unlisted: bool) -> bool {
    match result {
        Ok(models) => !allow_unlisted && models.ids().is_err(),
        Err(PageError::Unreachable(_)) => true,
        Err(PageError::Refused {
            status,
            error,
            retry_after,
        }) => {
            !allow_unlisted
                || matches!(
                    ServerState::of_refusal(*status, error, *retry_after),
                    Some(ServerState::Loading)
                )
        }
        Err(PageError::NotOffered { .. } | PageError::Unreadable { .. }) => !allow_unlisted,
    }
}

impl<'a> Reading<'a> {
    pub(crate) fn new(transport: &'a Transport) -> Self {
        let short = Duration::from_millis(SHORT_BOUND.get()).min(transport.first_byte());
        Self::with_deadline(transport, None, Instant::now() + short)
    }

    pub(crate) fn for_status(transport: &'a Transport, remembered: &'a Remembered) -> Self {
        let deadline = Instant::now() + Duration::from_millis(SHORT_BOUND.get());
        Self::with_deadline(transport, Some(remembered), deadline)
    }

    const fn with_deadline(
        transport: &'a Transport,
        remembered: Option<&'a Remembered>,
        deadline: Instant,
    ) -> Self {
        Self {
            transport,
            remembered,
            deadline,
            models: None,
            health: None,
            props: None,
            slots: None,
            metrics: None,
            cache: None,
            cache_files: None,
            ollama_version: None,
            ps: None,
            show: None,
            lmstudio: None,
            input_tokens: None,
        }
    }

    pub(crate) async fn connect_round(&mut self, allow_unlisted: bool) {
        if self.models.is_some() && self.props.is_some() {
            return;
        }
        let models_fut = fetch_raw(self.transport, self.remembered, Route::Models, None, None);
        let props_fut = fetch_raw(
            self.transport,
            self.remembered,
            Route::Props,
            None,
            Some(self.deadline),
        );
        tokio::pin!(models_fut);
        tokio::pin!(props_fut);
        let (models, props) = tokio::select! {
            biased;
            models = &mut models_fut => {
                let models = parse::<Models>(models);
                let props = if models_fatal(&models, allow_unlisted) {
                    None
                } else {
                    Some(parse::<Props>(props_fut.await))
                };
                (models, props)
            }
            props = &mut props_fut => {
                let props = Some(parse::<Props>(props));
                let models = parse::<Models>(models_fut.await);
                (models, props)
            }
        };
        self.models = Some(models);
        self.props = props;
    }

    pub(crate) async fn window_round(&mut self) {
        if self.ps.is_some() && self.lmstudio.is_some() {
            return;
        }
        let (ps, lmstudio) = tokio::join!(
            fetch_raw(
                self.transport,
                self.remembered,
                Route::OllamaPs,
                None,
                Some(self.deadline),
            ),
            fetch_raw(
                self.transport,
                self.remembered,
                Route::LmStudioModels,
                None,
                Some(self.deadline),
            ),
        );
        self.ps = Some(parse::<Ps>(ps));
        self.lmstudio = Some(parse::<LmStudio>(lmstudio));
    }

    pub(crate) async fn show(&mut self, model: &ModelName) -> Option<&Show> {
        if self.show.is_none() {
            let asked = json!({ "model": model.as_str() });
            let result = match serde_json::to_vec(&asked) {
                Ok(body) => parse::<Show>(
                    fetch_raw(
                        self.transport,
                        self.remembered,
                        Route::OllamaShow,
                        Some(Bytes::from(body)),
                        Some(self.deadline),
                    )
                    .await,
                ),
                Err(source) => Err(PageError::Unreadable {
                    why: Unreadable::Body {
                        what: format!("the model's name does not serialize ({source})"),
                    },
                }),
            };
            self.show = Some(result);
        }
        self.show.as_ref().and_then(|res| res.as_ref().ok())
    }

    pub(crate) async fn status_round(&mut self) {
        let (health, props, slots, metrics, cache, cache_files) = tokio::join!(
            fetch_raw(
                self.transport,
                self.remembered,
                Route::Health,
                None,
                Some(self.deadline),
            ),
            fetch_raw(
                self.transport,
                self.remembered,
                Route::Props,
                None,
                Some(self.deadline),
            ),
            fetch_raw(
                self.transport,
                self.remembered,
                Route::Slots,
                None,
                Some(self.deadline),
            ),
            fetch_raw(
                self.transport,
                self.remembered,
                Route::Metrics,
                None,
                Some(self.deadline),
            ),
            fetch_raw(
                self.transport,
                self.remembered,
                Route::Cache,
                None,
                Some(self.deadline),
            ),
            fetch_raw(
                self.transport,
                self.remembered,
                Route::CacheFiles,
                None,
                Some(self.deadline),
            ),
        );
        self.health = Some(parse::<HealthPage>(health));
        self.props = Some(parse::<Props>(props));
        self.slots = Some(parse::<SlotsPage>(slots));
        self.metrics = Some(parse::<MetricsView>(metrics));
        self.cache = Some(parse::<CachePage>(cache));
        self.cache_files = Some(parse::<CacheFilesPage>(cache_files));
    }

    pub(crate) async fn ollama_version(&mut self) {
        if self.ollama_version.is_none() {
            let raw = fetch_raw(
                self.transport,
                self.remembered,
                Route::OllamaVersion,
                None,
                Some(self.deadline),
            )
            .await;
            self.ollama_version = Some(parse::<VersionPage>(raw));
        }
    }

    pub(crate) async fn ps(&mut self) {
        if self.ps.is_none() {
            let raw = fetch_raw(
                self.transport,
                self.remembered,
                Route::OllamaPs,
                None,
                Some(self.deadline),
            )
            .await;
            self.ps = Some(parse::<Ps>(raw));
        }
    }

    pub(crate) async fn input_tokens(&mut self, body: Bytes) -> &Result<InputTokens, PageError> {
        if self.input_tokens.is_none() {
            let raw = fetch_raw(
                self.transport,
                self.remembered,
                Route::InputTokens,
                Some(body),
                None,
            )
            .await;
            self.input_tokens = Some(parse::<InputTokens>(raw));
        }
        self.input_tokens.get_or_insert_with(|| Err(absent()))
    }

    pub(crate) fn take_models(&mut self) -> Option<Result<Models, PageError>> {
        self.models.take()
    }

    pub(crate) fn props(&self) -> Option<&Props> {
        self.props.as_ref().and_then(|res| res.as_ref().ok())
    }

    pub(crate) fn ps_result(&self) -> Option<&Result<Ps, PageError>> {
        self.ps.as_ref()
    }

    pub(crate) fn lmstudio(&self) -> Option<&LmStudio> {
        self.lmstudio.as_ref().and_then(|res| res.as_ref().ok())
    }

    pub(crate) fn take_health(&mut self) -> Option<Result<HealthPage, PageError>> {
        self.health.take()
    }

    pub(crate) fn take_props(&mut self) -> Option<Result<Props, PageError>> {
        self.props.take()
    }

    pub(crate) fn take_slots(&mut self) -> Option<Result<SlotsPage, PageError>> {
        self.slots.take()
    }

    pub(crate) fn take_metrics(&mut self) -> Option<Result<MetricsView, PageError>> {
        self.metrics.take()
    }

    pub(crate) fn take_cache(&mut self) -> Option<Result<CachePage, PageError>> {
        self.cache.take()
    }

    pub(crate) fn take_cache_files(&mut self) -> Option<Result<CacheFilesPage, PageError>> {
        self.cache_files.take()
    }

    pub(crate) fn take_ollama_version(&mut self) -> Option<Result<VersionPage, PageError>> {
        self.ollama_version.take()
    }

    pub(crate) fn take_ps(&mut self) -> Option<Result<Ps, PageError>> {
        self.ps.take()
    }
}
