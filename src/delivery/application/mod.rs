pub mod connection_service;
pub mod delivery_schedule;
pub mod result_service;
pub mod search;
pub mod server_call;
pub mod shipping_service;
pub mod upload;

#[cfg(test)]
pub mod fake_world;
#[cfg(test)]
mod connection_tests;
#[cfg(test)]
mod shipping_tests;
