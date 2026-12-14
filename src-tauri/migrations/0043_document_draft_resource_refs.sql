-- 为文档式批量录入草稿登记受管图片引用并纳入统一资源引用汇总视图。
CREATE TABLE document_question_draft_resource_refs (
    draft_id TEXT NOT NULL REFERENCES document_question_drafts(id) ON DELETE CASCADE,
    resource_id TEXT NOT NULL REFERENCES resources(id) ON DELETE RESTRICT,
    PRIMARY KEY(draft_id, resource_id)
) STRICT;
CREATE INDEX idx_document_question_draft_resource_refs_resource
    ON document_question_draft_resource_refs(resource_id, draft_id);
DROP VIEW resource_reference_counts;
DROP VIEW resource_all_refs;
CREATE VIEW resource_all_refs AS
 SELECT 'question' AS owner_kind,id AS reference_id,question_id AS owner_id,resource_id FROM question_resource_refs
 UNION ALL SELECT 'paper_item',id,paper_item_id,resource_id FROM paper_item_resource_refs
 UNION ALL SELECT 'draft',id,draft_id,resource_id FROM draft_resource_refs
 UNION ALL SELECT 'document_draft',draft_id||':'||resource_id,draft_id,resource_id FROM document_question_draft_resource_refs
 UNION ALL SELECT 'word_import_item',id,import_item_id,resource_id FROM word_import_item_resource_refs
 UNION ALL SELECT 'paper_recovery',resource_id,CAST(slot AS TEXT),resource_id FROM paper_recovery_resource_refs
 UNION ALL SELECT 'question_history',history_id||':'||resource_id,history_id,resource_id FROM question_history_resource_refs;
CREATE VIEW resource_reference_counts AS SELECT resource_id,COUNT(*) AS reference_count FROM resource_all_refs GROUP BY resource_id;
