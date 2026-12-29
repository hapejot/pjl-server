//! Transaktion ueber mehrere Store-Aufrufe, z. B. fuer ein OData-Changeset.
//!
//! Die Transaktion haengt an der laufenden Task: Alle Zugriffe innerhalb von
//! [`Transaction::scope`] nehmen teil, auch die der Hooks. Wer Arbeit an eine andere Task
//! oder einen anderen Thread abgibt, reicht [`Transaction::current`] selbst weiter.

use std::any::Any;
use std::future::Future;
use std::sync::Arc;

use crate::StoreError;

tokio::task_local! {
    static CURRENT: Option<Transaction>;
}

/// Backend-Seite einer Transaktion. Wird sie ohne `commit` fallen gelassen, muss das
/// Backend alle Aenderungen verwerfen.
#[async_trait::async_trait]
pub trait StoreTransaction: Any + Send + Sync {
    async fn commit(&self) -> Result<(), StoreError>;
    async fn rollback(&self);
}

#[derive(Clone)]
pub struct Transaction(Arc<dyn StoreTransaction>);

impl Transaction {
    pub fn new(inner: Arc<dyn StoreTransaction>) -> Self {
        Self(inner)
    }

    /// Transaktion der laufenden Task.
    pub fn current() -> Option<Self> {
        CURRENT.try_with(Clone::clone).ok().flatten()
    }

    /// Transaktion der laufenden Task, sofern sie zum Backend `T` gehoert.
    pub fn current_as<T: StoreTransaction>() -> Option<Arc<T>> {
        let inner: Arc<dyn Any + Send + Sync> = Self::current()?.0;
        inner.downcast().ok()
    }

    pub async fn scope<F: Future>(&self, work: F) -> F::Output {
        Self::scope_optional(Some(self.clone()), work).await
    }

    /// Wie [`Transaction::scope`], fuer eine weitergereichte [`Transaction::current`].
    pub async fn scope_optional<F: Future>(transaction: Option<Self>, work: F) -> F::Output {
        CURRENT.scope(transaction, work).await
    }

    pub async fn commit(self) -> Result<(), StoreError> {
        self.0.commit().await
    }

    pub async fn rollback(self) {
        self.0.rollback().await
    }
}
