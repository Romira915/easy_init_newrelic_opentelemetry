use opentelemetry::metrics::{AsyncInstrument, MeterProvider};
use opentelemetry::KeyValue;
use opentelemetry_otlp::{
    LogExporter, MetricExporter, Protocol, SpanExporter, WithExportConfig, WithHttpConfig,
};
use opentelemetry_sdk::logs::SdkLoggerProvider;
use opentelemetry_sdk::metrics::SdkMeterProvider;
use opentelemetry_sdk::trace::SdkTracerProvider;
use opentelemetry_sdk::Resource;
use std::collections::HashMap;
use std::time::Instant;

const API_KEY_HEADER: &str = "api-key";

fn signal_endpoint(base_endpoint: &str, signal: &str) -> String {
    format!("{}/v1/{signal}", base_endpoint.trim_end_matches('/'))
}

fn api_key_headers(license_key: &str) -> HashMap<String, String> {
    HashMap::from([(API_KEY_HEADER.to_owned(), license_key.to_owned())])
}

pub(crate) fn resource(
    service_name: &str,
    host_name: &str,
    service_version: Option<&str>,
) -> Resource {
    let mut attrs = vec![
        KeyValue::new(
            opentelemetry_semantic_conventions::resource::SERVICE_NAME,
            service_name.to_owned(),
        ),
        KeyValue::new(
            opentelemetry_semantic_conventions::resource::HOST_NAME,
            host_name.to_owned(),
        ),
        KeyValue::new(
            opentelemetry_semantic_conventions::resource::SERVICE_INSTANCE_ID,
            format!("{host_name}:{}", std::process::id()),
        ),
        KeyValue::new(
            opentelemetry_semantic_conventions::resource::PROCESS_PID,
            i64::from(std::process::id()),
        ),
        KeyValue::new(
            opentelemetry_semantic_conventions::resource::PROCESS_RUNTIME_NAME,
            "rust",
        ),
        KeyValue::new(
            opentelemetry_semantic_conventions::resource::PROCESS_EXECUTABLE_NAME,
            std::env::current_exe()
                .ok()
                .and_then(|path| {
                    path.file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                })
                .unwrap_or_default(),
        ),
        KeyValue::new(
            opentelemetry_semantic_conventions::resource::OS_TYPE,
            std::env::consts::OS,
        ),
    ];

    if let Some(version) = service_version {
        attrs.push(KeyValue::new(
            opentelemetry_semantic_conventions::resource::SERVICE_VERSION,
            version.to_owned(),
        ));
    }

    Resource::builder().with_attributes(attrs).build()
}

pub(crate) fn init_logger_provider(
    new_relic_otlp_endpoint: &str,
    new_relic_license_key: &str,
    resource: Resource,
) -> Result<SdkLoggerProvider, crate::Error> {
    let exporter = LogExporter::builder()
        .with_http()
        .with_endpoint(signal_endpoint(new_relic_otlp_endpoint, "logs"))
        .with_headers(api_key_headers(new_relic_license_key))
        .with_protocol(Protocol::HttpBinary)
        .build()?;

    Ok(SdkLoggerProvider::builder()
        .with_resource(resource)
        .with_batch_exporter(exporter)
        .build())
}

pub(crate) fn init_tracer_provider(
    new_relic_otlp_endpoint: &str,
    new_relic_license_key: &str,
    resource: Resource,
) -> Result<SdkTracerProvider, crate::Error> {
    let exporter = SpanExporter::builder()
        .with_http()
        .with_endpoint(signal_endpoint(new_relic_otlp_endpoint, "traces"))
        .with_headers(api_key_headers(new_relic_license_key))
        .with_protocol(Protocol::HttpBinary)
        .build()?;

    Ok(SdkTracerProvider::builder()
        .with_resource(resource)
        .with_batch_exporter(exporter)
        .build())
}

pub(crate) fn init_process_metrics(meter_provider: &SdkMeterProvider) {
    let meter = meter_provider.meter("process");
    let start_time = Instant::now();

    // process.uptime
    let _uptime = meter
        .f64_observable_gauge("process.uptime")
        .with_description("The time the process has been running.")
        .with_unit("s")
        .with_callback(move |observer: &dyn AsyncInstrument<f64>| {
            observer.observe(start_time.elapsed().as_secs_f64(), &[]);
        })
        .build();

    // process.memory.usage (RSS) - Linux only
    #[cfg(target_os = "linux")]
    {
        let _rss = meter
            .u64_observable_gauge("process.memory.usage")
            .with_description("The amount of physical memory in use.")
            .with_unit("By")
            .with_callback(|observer: &dyn AsyncInstrument<u64>| {
                if let Some(rss) = read_proc_status_field("VmRSS") {
                    observer.observe(rss * 1024, &[]);
                }
            })
            .build();

        let _vsz = meter
            .u64_observable_gauge("process.memory.virtual")
            .with_description("The amount of virtual memory in use.")
            .with_unit("By")
            .with_callback(|observer: &dyn AsyncInstrument<u64>| {
                if let Some(vsz) = read_proc_status_field("VmSize") {
                    observer.observe(vsz * 1024, &[]);
                }
            })
            .build();

        let _threads = meter
            .u64_observable_gauge("process.thread.count")
            .with_description("Process threads count.")
            .with_callback(|observer: &dyn AsyncInstrument<u64>| {
                if let Some(threads) = read_proc_status_field("Threads") {
                    observer.observe(threads, &[]);
                }
            })
            .build();
    }
}

#[cfg(target_os = "linux")]
fn read_proc_status_field(field: &str) -> Option<u64> {
    let contents = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in contents.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name == field {
            return value.split_whitespace().next()?.parse().ok();
        }
    }
    None
}

pub(crate) fn init_metrics(
    new_relic_otlp_endpoint: &str,
    new_relic_license_key: &str,
    resource: Resource,
) -> Result<opentelemetry_sdk::metrics::SdkMeterProvider, crate::Error> {
    let exporter = MetricExporter::builder()
        .with_http()
        .with_endpoint(signal_endpoint(new_relic_otlp_endpoint, "metrics"))
        .with_headers(api_key_headers(new_relic_license_key))
        .with_protocol(Protocol::HttpBinary)
        .build()?;

    let reader = opentelemetry_sdk::metrics::PeriodicReader::builder(exporter).build();

    Ok(opentelemetry_sdk::metrics::SdkMeterProvider::builder()
        .with_reader(reader)
        .with_resource(resource)
        .build())
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentelemetry::Value;

    fn find_attr<'a>(res: &'a Resource, key: &str) -> Option<&'a Value> {
        res.iter()
            .find(|(attribute, _)| attribute.as_str() == key)
            .map(|(_, value)| value)
    }

    #[test]
    fn resource_contains_service_name_and_host() {
        let res = resource("my-service", "my-host", None);

        let service_name = find_attr(&res, "service.name").expect("service.name should be present");
        assert_eq!(service_name.as_str(), "my-service");

        let host_name = find_attr(&res, "host.name").expect("host.name should be present");
        assert_eq!(host_name.as_str(), "my-host");
    }

    #[test]
    fn resource_contains_process_pid() {
        let res = resource("svc", "host", None);

        let pid = find_attr(&res, "process.pid").expect("process.pid should be present");
        assert_eq!(pid.as_str(), std::process::id().to_string());
    }

    #[test]
    fn resource_contains_service_instance_id() {
        let res = resource("svc", "my-host", None);

        let instance_id =
            find_attr(&res, "service.instance.id").expect("service.instance.id should be present");
        let expected = format!("my-host:{}", std::process::id());
        assert_eq!(instance_id.as_str(), expected);
    }

    #[test]
    fn resource_contains_os_type() {
        let res = resource("svc", "host", None);

        let os_type = find_attr(&res, "os.type").expect("os.type should be present");
        assert_eq!(os_type.as_str(), std::env::consts::OS);
    }

    #[test]
    fn resource_contains_service_version_when_provided() {
        let res = resource("svc", "host", Some("1.2.3"));

        let version =
            find_attr(&res, "service.version").expect("service.version should be present");
        assert_eq!(version.as_str(), "1.2.3");
    }

    #[test]
    fn resource_omits_service_version_when_none() {
        let res = resource("svc", "host", None);

        assert!(find_attr(&res, "service.version").is_none());
    }

    #[test]
    fn signal_endpoint_removes_trailing_slashes() {
        assert_eq!(
            signal_endpoint("https://example.test///", "logs"),
            "https://example.test/v1/logs"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn read_proc_status_field_returns_threads() {
        let threads = read_proc_status_field("Threads");
        assert!(threads.is_some_and(|value| value >= 1));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn read_proc_status_field_requires_an_exact_field_name() {
        assert!(read_proc_status_field("ThreadsExtra").is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn read_proc_status_field_returns_none_for_unknown() {
        assert!(read_proc_status_field("NonExistentField").is_none());
    }
}
