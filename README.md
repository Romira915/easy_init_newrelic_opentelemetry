# Easy Init NewRelic OpenTelemetry

This crate provides a subscriber for OpenTelemetry that sends traces, metrics, and logs to New Relic.

## Example
```rust,no_run
use easy_init_newrelic_opentelemetry::NewRelicSubscriberInitializer;
use time::macros::offset;

fn main() {
    let _guard = NewRelicSubscriberInitializer::default()
        .newrelic_otlp_endpoint("http://localhost:4317")
        .newrelic_license_key("1234567890abcdef1234567890abcdef12345678")
        .newrelic_service_name("test-service")
        .host_name("test-host")
        .timestamps_offset(offset!(+00:00:00))
        .init()
        .expect("Failed to initialize telemetry");
}
```

## Configuration

Builder values take precedence over environment variables. The following variables
are used when the corresponding builder value is omitted:

- `NEW_RELIC_LICENSE_KEY`
- `OTEL_SERVICE_NAME`
- `OTEL_EXPORTER_OTLP_ENDPOINT`

When no license key is configured, only the local tracing output is enabled.
Keep the returned `TelemetryGuard` alive until the application exits so pending
telemetry can be flushed.
