use super::*;

#[test]
fn sparse_review_uses_source_row_numbers_for_batch_render_failures() {
    let studio = Studio::new(Sample::Carton).unwrap();
    let template = studio.editor.template();
    let mut records = RecordList::from_csv(
        b"order,destination,sscc\n000042,DEN,000123456789012343\n000099,,bad\n000107,OAK,bad\n",
    )
    .unwrap();
    let error = prepare(&records, template, vec![1, 3]).unwrap_err();
    assert_eq!(error.row, Some(3));
    records.correct(3, "sscc", "000123456789012350").unwrap();
    let review = prepare(&records, template, vec![1, 3]).unwrap();
    assert_eq!(review.rows, [1, 3]);
    let error = prepare(&records, template, vec![1, 2, 3]).unwrap_err();
    assert_eq!(error.row, Some(2));
    assert_eq!(error.field.as_deref(), Some("destination"));
}
