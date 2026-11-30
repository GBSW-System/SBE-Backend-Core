INSERT INTO users(id,name,account_type,status) VALUES (91,'운영자','OFFICIAL','ACTIVE'),(92,'감사자','OFFICIAL','ACTIVE');
INSERT INTO user_sessions(user_id,token_hash,expires_at)
VALUES (91,sha256(convert_to('ops-test','UTF8')),now()+interval '1 hour'),(92,sha256(convert_to('auditor-test','UTF8')),now()+interval '1 hour');
INSERT INTO user_permissions(user_id,permission_id)
SELECT 91,id FROM permissions WHERE code IN ('core.services.manage','core.ops.read','core.privacy.audit.read');
INSERT INTO user_permissions(user_id,permission_id) SELECT 92,id FROM permissions WHERE code='core.audit.read';
INSERT INTO services(id,code,name,status) VALUES (91,'ops-base','Base','ACTIVE'),(92,'ops-sub','Sub','ACTIVE'),(93,'ops-paused','Paused','INACTIVE');
INSERT INTO service_accounts(id,service_id,client_id,name,status,token_hash)
SELECT id,id,code,name,'ACTIVE',sha256(convert_to(code,'UTF8')) FROM services WHERE id IN (91,92);
INSERT INTO service_account_permissions(service_account_id,permission_id) SELECT a.id,p.id
FROM service_accounts a CROSS JOIN permissions p WHERE a.id IN (91,92) AND p.code IN ('service-account.events.consume','service-account.configuration.read');
