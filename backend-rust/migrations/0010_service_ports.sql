INSERT INTO permissions(code,name,is_system) VALUES
    ('service-account.ports.report','소유 서비스 인스턴스 포트 보고',TRUE),
    ('service-account.ports.read','연결된 서비스의 포트 목록 조회',TRUE);

CREATE TABLE service_port_leases (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    service_id BIGINT NOT NULL REFERENCES services(id) ON DELETE CASCADE,
    instance_id VARCHAR(64) COLLATE "C" NOT NULL CHECK (instance_id ~ '^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$'),
    account_id BIGINT NOT NULL REFERENCES service_accounts(id) ON DELETE CASCADE,
    credential_revision BIGINT NOT NULL,
    lifecycle_revision BIGINT NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    UNIQUE(service_id, instance_id)
);
CREATE INDEX idx_service_port_leases_expiration ON service_port_leases(expires_at);

CREATE TABLE service_instance_ports (
    lease_id BIGINT NOT NULL REFERENCES service_port_leases(id) ON DELETE CASCADE,
    protocol VARCHAR(16) COLLATE "C" NOT NULL CHECK (protocol IN ('http','https','grpc','grpcs','postgresql','redis','tcp','udp')),
    port INTEGER NOT NULL CHECK (port BETWEEN 1 AND 65535),
    PRIMARY KEY (lease_id,protocol,port)
);
