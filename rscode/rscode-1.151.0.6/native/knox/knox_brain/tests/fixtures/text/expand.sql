(new.content || ' ' || ifnull((
    SELECT group_concat(substr(new.content, i, 2), ' ')
    FROM (
      WITH RECURSIVE cjk_seq(i) AS (
        SELECT 1
        UNION ALL
        SELECT i + 1 FROM cjk_seq WHERE i < length(new.content)
      )
      SELECT i FROM cjk_seq
      WHERE i < length(new.content)
        AND (unicode(substr(new.content, i, 1)) BETWEEN 12352 AND 12543 OR unicode(substr(new.content, i, 1)) BETWEEN 13312 AND 40959 OR unicode(substr(new.content, i, 1)) BETWEEN 44032 AND 55215 OR unicode(substr(new.content, i, 1)) BETWEEN 63744 AND 64255)
        AND (unicode(substr(new.content, i + 1, 1)) BETWEEN 12352 AND 12543 OR unicode(substr(new.content, i + 1, 1)) BETWEEN 13312 AND 40959 OR unicode(substr(new.content, i + 1, 1)) BETWEEN 44032 AND 55215 OR unicode(substr(new.content, i + 1, 1)) BETWEEN 63744 AND 64255)
    )
  ), ''))
