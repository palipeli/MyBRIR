//! What `rexie` offers, on our files.

use crate::{files, JsValue};

pub type Error = JsValue;
type R<T> = Result<T, Error>;

#[derive(Clone, Copy, PartialEq)]
pub enum TransactionMode {
    ReadOnly,
    ReadWrite,
}
pub struct ObjectStore;
impl ObjectStore {
    #[allow(clippy::new_ret_no_self)]
    pub fn new(_: &str) -> ObjectStore {
        ObjectStore
    }
}
pub struct Rexie(String);
pub struct Builder(String);
impl Builder {
    pub fn version(self, _: u32) -> Builder {
        self
    }
    pub fn add_object_store(self, _: ObjectStore) -> Builder {
        self
    }
    pub async fn build(self) -> R<Rexie> {
        Ok(Rexie(self.0))
    }
}
impl Rexie {
    pub fn builder(name: &str) -> Builder {
        Builder(name.into())
    }
    pub fn transaction<T: AsRef<str>>(&self, _: &[T], _: TransactionMode) -> R<Transaction> {
        Ok(Transaction(self.0.clone()))
    }
}
/// Every write is complete by itself.
pub struct Transaction(String);
impl Transaction {
    pub fn store(&self, name: &str) -> R<Store> {
        Ok(Store(self.0.clone(), name.into()))
    }
    pub async fn done(self) -> R<()> {
        Ok(())
    }
}
pub struct Store(String, String);
impl Store {
    pub async fn get(&self, key: JsValue) -> R<Option<JsValue>> {
        Ok(files::get(&self.0, &self.1, &key.text()))
    }
    pub async fn put(&self, v: &JsValue, key: Option<&JsValue>) -> R<JsValue> {
        let key = key.cloned().unwrap_or_default();
        files::put(&self.0, &self.1, &key.text(), v)?;
        Ok(key)
    }
    pub async fn delete(&self, key: JsValue) -> R<()> {
        files::delete(&self.0, &self.1, &key.text());
        Ok(())
    }
    pub async fn get_all_keys(&self, _: Option<()>, _: Option<u32>) -> R<Vec<JsValue>> {
        Ok(files::keys(&self.0, &self.1).into_iter().map(Into::into).collect())
    }
}
